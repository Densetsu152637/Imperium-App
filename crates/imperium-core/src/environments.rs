//! Environments: named sets of folders sessions work in, kept in `environments.json` in the
//! daemon's data folder. An environment's folders are the sandbox its sessions' tools may use;
//! the first is the working directory. An environment's runtime says where its tools run; for a
//! remote runtime (a Docker container, WSL, SSH) its folders are paths there and are not checked
//! on this machine.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use imperium_protocol::agents::{AgentPermissions, EnvironmentAgent};
use imperium_protocol::initiative::Initiative;
use imperium_protocol::methods::{
    EnvironmentCreateParams, EnvironmentInfo, EnvironmentRuntime, EnvironmentSessionDefaults,
    EnvironmentUpdateParams,
};
use imperium_tools::runtime::{normalize_posix, wsl_path};
use serde::{Deserialize, Serialize};

use crate::environment_access::resolved_wsl_folder;

#[derive(Debug, thiserror::Error)]
pub enum EnvironmentError {
    #[error("no environment {0:?}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("folder {0}: {1}")]
    Folder(String, std::io::Error),
    #[error("could not save the environments: {0}")]
    Save(std::io::Error),
    /// The saved environments could not be read at start, so nothing is saved over them.
    #[error("{0}")]
    ReadOnly(String),
    /// A folder the caller may not give an environment (the protected list of
    /// `environment_access`): answered as a refusal, not as invalid params.
    #[error("permission denied: {0}")]
    Refused(String),
}

/// Why a folder may not be stored, judged on the folder as the caller wrote it and as the store
/// keeps it (resolved, for a folder on this machine): `None` lets it through. The store applies
/// it after resolving the folder and before saving anything.
pub(crate) type FolderGuard<'a> = &'a dyn Fn(&str, &str) -> Option<String>;

/// The id of the built-in Home environment: fixed, and valid as a folder name
/// ([`crate::workspaces::safe_id`]), since its working folder is named after it.
pub(crate) const HOME_ID: &str = "home";

/// The Home environment as first made: no project folders, on this machine. Its working
/// folder holds its `Memory.md` and its sessions' scratch folders.
fn home() -> EnvironmentInfo {
    EnvironmentInfo {
        id: HOME_ID.into(),
        name: "Home".into(),
        icon: Some("house".into()),
        color: Some("#c9822b".into()),
        folders: Vec::new(),
        pinned: false,
        runtime: EnvironmentRuntime::Local,
        persistent_agent: false,
        pet: None,
        agent_session_id: None,
        // No agents until the user adds one.
        agents: Vec::new(),
        permissions: Default::default(),
        // There are no repositories to open.
        project_worktrees: false,
        worktree_dir: None,
        builtin: true,
        plugins: Default::default(),
        temporary: false,
        sessions: None,
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    environments: Vec<EnvironmentInfo>,
}

/// The environment store. Every change is written to disk before it is visible.
#[derive(Debug)]
pub struct Environments {
    path: PathBuf,
    list: Mutex<Vec<EnvironmentInfo>>,
    /// Why the saved file could not be read, when it could not: every change is then refused.
    read_only: Option<String>,
    /// Agents made from a legacy persistent session when the file was loaded, until each starts
    /// for the first time (its session is then titled after the agent).
    migrated: Mutex<std::collections::HashSet<String>>,
    /// The environments evaluation runs made for their folders, with how many runs still use
    /// each. Held for the whole of a claim or release, so runs on one new folder cannot each
    /// create (or each delete) it. The ids are also kept in a file beside the store, so a
    /// daemon that dies mid-run does not leave them behind: the next one sweeps them.
    run_made: Mutex<std::collections::HashMap<String, usize>>,
}

impl Environments {
    /// Reads `path`; a missing file is an empty store. An unreadable one is set aside with a
    /// warning, and the store is then read-only: it lists Home, but every change fails with
    /// [`EnvironmentError::ReadOnly`] so nothing is saved over what could not be read.
    pub fn load(path: PathBuf) -> Self {
        let mut read_only: Option<String> = None;
        let mut set_aside = |path: &Path, error: &dyn std::fmt::Display| {
            let aside = path.with_extension("json.unreadable");
            tracing::warn!(path = %path.display(), %error, "could not read the environments; setting the file aside");
            // What is said about the file is what happened to it.
            read_only = Some(match std::fs::rename(path, aside) {
                Ok(()) => format!(
                    "the saved environments could not be read ({error}); the file was set aside as \
                     environments.json.unreadable, and changes are refused so it is not replaced. \
                     Restore the file and restart the daemon"
                ),
                Err(rename) => {
                    tracing::warn!(error = %rename, "could not set the environments file aside; it is left as it is");
                    format!(
                        "the saved environments could not be read ({error}) and could not be set \
                         aside; the file is left as it is, and changes are refused so it is not \
                         replaced. Fix or restore it and restart the daemon"
                    )
                }
            });
        };
        let list = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<File>(&text) {
                Ok(file) => file.environments,
                Err(error) => {
                    set_aside(&path, &error);
                    Vec::new()
                }
            },
            // No file yet: a fresh store.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            // Anything else (permissions, a folder in the way, a failing disk) says nothing about
            // what is in the file, so it is never replaced by a store of just Home.
            Err(error) => {
                set_aside(&path, &error);
                Vec::new()
            }
        };
        let mut list = list;
        // Environments an evaluation run made for its folder, whose daemon ended before the run
        // did, are not the user's: they go.
        if read_only.is_none() {
            let left = read_run_made(&path);
            if !left.is_empty() {
                let before = list.len();
                list.retain(|env| env.builtin || !left.contains(&env.id));
                if list.len() != before {
                    tracing::info!(
                        removed = before - list.len(),
                        "removed environments an evaluation run left behind"
                    );
                    if let Err(error) = save(&path, &list) {
                        tracing::warn!(path = %path.display(), %error, "could not save the environments after removing a run's");
                    }
                }
                write_run_made(&path, &std::collections::HashSet::new());
            }
        }
        // Environments saved before multiple agents had one persistent session: it becomes
        // the environment's agent, with the session it had (history and all).
        let mut migrated = false;
        let mut migrated_agents = std::collections::HashSet::new();
        for env in &mut list {
            if migrate_legacy_agent(env) {
                migrated = true;
                migrated_agents.extend(env.agents.iter().map(|agent| agent.id.clone()));
            }
            normalize(env);
        }
        if migrated && let Err(error) = save(&path, &list) {
            tracing::warn!(path = %path.display(), %error, "could not save the migrated environments");
        }
        let save_home = read_only.is_none();
        // Agents made from a legacy session wait for their first start to be retitled; the wait
        // is kept in a file, so a start that failed, or a restart before it, does not lose it.
        let had_pending = !migrated_agents.is_empty();
        let mut pending = read_pending(&path);
        pending.extend(migrated_agents);
        pending.retain(|id| {
            list.iter()
                .any(|env| env.agents.iter().any(|agent| agent.id == *id))
        });
        if had_pending {
            write_pending(&path, &pending);
        }
        let store = Environments {
            path,
            list: Mutex::new(list),
            read_only,
            migrated: Mutex::new(pending),
            run_made: Mutex::new(std::collections::HashMap::new()),
        };
        store.ensure_home(save_home);
        store
    }

    /// Makes sure Home is there, first in the list, and marked built in: on a fresh start, and
    /// for a store written before Home existed. Nothing else in the store is touched.
    fn ensure_home(&self, save_it: bool) {
        let mut list = self.lock();
        let mut next = list.clone();
        match next.iter().position(|env| env.id == HOME_ID) {
            Some(0) => {
                if next[0].builtin {
                    return;
                }
                next[0].builtin = true;
            }
            Some(at) => {
                let mut env = next.remove(at);
                env.builtin = true;
                next.insert(0, env);
            }
            None => next.insert(0, home()),
        }
        if save_it && let Err(error) = save(&self.path, &next) {
            tracing::warn!(%error, "could not save the Home environment; it is kept in memory");
        }
        *list = next;
    }

    /// Whether `agent_id` was made from a legacy persistent session at load and has not started
    /// since; true once, so its session is retitled on its first start only.
    pub fn take_migrated(&self, agent_id: &str) -> bool {
        let mut pending = self
            .migrated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let was = pending.remove(agent_id);
        if was {
            write_pending(&self.path, &pending);
        }
        was
    }

    pub fn list(&self) -> Vec<EnvironmentInfo> {
        self.lock().clone()
    }

    pub fn get(&self, id: &str) -> Option<EnvironmentInfo> {
        self.lock().iter().find(|env| env.id == id).cloned()
    }

    /// Finds an environment by id, else by name (ignoring case); a name shared by several
    /// environments is refused as ambiguous.
    pub fn find(&self, id_or_name: &str) -> Result<EnvironmentInfo, EnvironmentError> {
        if let Some(env) = self.get(id_or_name) {
            return Ok(env);
        }
        let list = self.lock();
        let named: Vec<_> = list
            .iter()
            .filter(|env| env.name.eq_ignore_ascii_case(id_or_name.trim()))
            .collect();
        match named.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(EnvironmentError::NotFound(id_or_name.to_string())),
            _ => Err(EnvironmentError::Invalid(format!(
                "{} environments are named {id_or_name:?}; use an id",
                named.len()
            ))),
        }
    }

    pub fn create(
        &self,
        params: EnvironmentCreateParams,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        self.create_guarded(params, None)
    }

    /// [`Self::create`], with each folder checked by `guard` (see [`FolderGuard`]) once it is
    /// resolved: one refused folder refuses the whole environment, and nothing is saved.
    pub fn create_guarded(
        &self,
        params: EnvironmentCreateParams,
        guard: Option<FolderGuard<'_>>,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        let name = valid_name(&params.name)?;
        let runtime = valid_runtime(params.runtime.unwrap_or_default())?;
        let worktree_dir = params
            .worktree_dir
            .clone()
            .map(valid_worktree_dir)
            .transpose()?;
        let permissions = params
            .permissions
            .as_ref()
            .map(|set| crate::permissions::checked(set, &[]))
            .transpose()
            .map_err(EnvironmentError::Invalid)?
            .unwrap_or_default();
        let mut checked: Vec<String> = Vec::new();
        let mut given_as: Vec<(String, String)> = Vec::new();
        for given in &params.folders {
            let folder = folder_for(&runtime, given)?;
            given_as.push((given.clone(), folder.clone()));
            if !checked
                .iter()
                .any(|known| same_in(&runtime, known, &folder))
            {
                checked.push(folder);
            }
        }
        let mut env = EnvironmentInfo {
            id: new_id().map_err(|error| EnvironmentError::Invalid(error.to_string()))?,
            name,
            icon: params.icon.filter(|icon| !icon.is_empty()),
            color: params.color.filter(|color| !color.is_empty()),
            folders: checked,
            runtime,
            // Deprecated alias: `persistent_agent: true` adds the default agent below.
            persistent_agent: false,
            agent_session_id: None,
            agents: Vec::new(),
            pet: params.pet.filter(|pet| !pet.is_empty()),
            pinned: false,
            permissions,
            project_worktrees: params.project_worktrees.unwrap_or(true),
            worktree_dir: worktree_dir.filter(|dir| !dir.is_empty()),
            builtin: false,
            plugins: Default::default(),
            temporary: params.temporary == Some(true),
            sessions: params.sessions,
        };
        if params.persistent_agent == Some(true) {
            add_default_agent(&mut env)?;
        }
        normalize(&mut env);
        self.change(|list| {
            // The guard runs under the store's lock, as the environment is added: no other
            // change to the list lies between the judgement and the insert.
            for (given, folder) in &given_as {
                if let Some(reason) = guard.and_then(|guard| guard(given, folder)) {
                    return Err(EnvironmentError::Refused(reason));
                }
            }
            list.push(env.clone());
            Ok(())
        })?;
        Ok(env)
    }

    /// Applies the fields `params` sets. A new runtime keeps the folders (translating Windows
    /// paths for WSL).
    pub fn update(
        &self,
        params: EnvironmentUpdateParams,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        let requested = params.name.clone();
        let worktree_dir = params.worktree_dir.map(valid_worktree_dir).transpose()?;
        let runtime = params.runtime.map(valid_runtime).transpose()?;
        // Rules the environment already has are not refused again.
        let current = self
            .get(&params.id)
            .map(|env| env.permissions.rules)
            .unwrap_or_default();
        let permissions = params
            .permissions
            .as_ref()
            .map(|set| crate::permissions::checked(set, &current))
            .transpose()
            .map_err(EnvironmentError::Invalid)?;
        self.change_one(&params.id, |env| {
            // Only a name that changes is checked: an environment saved before a character was
            // forbidden can still be edited (and its name sent back as it is) without renaming it.
            if let Some(name) = requested.filter(|name| *name != env.name) {
                env.name = valid_name(&name)?;
            }
            if let Some(icon) = params.icon {
                env.icon = (!icon.is_empty()).then_some(icon);
            }
            if let Some(color) = params.color {
                env.color = (!color.is_empty()).then_some(color);
            }
            if let Some(pinned) = params.pinned {
                env.pinned = pinned;
            }
            if let Some(runtime) = runtime {
                if env.builtin && runtime != EnvironmentRuntime::Local {
                    return Err(EnvironmentError::Invalid(
                        "Home works in its working folder on this machine; its runtime cannot change"
                            .into(),
                    ));
                }
                if matches!(runtime, EnvironmentRuntime::Wsl { .. }) {
                    for folder in &mut env.folders {
                        *folder = wsl_path(folder);
                    }
                }
                env.runtime = runtime;
            }
            // Deprecated alias for the agents list.
            match params.persistent_agent {
                Some(true) if env.agents.is_empty() => add_default_agent(env)?,
                Some(false) => remove_default_agent(env)?,
                _ => {}
            }
            if let Some(pet) = params.pet {
                env.pet = (!pet.is_empty()).then_some(pet);
            }
            if let Some(permissions) = permissions {
                env.permissions = permissions;
            }
            if let Some(on) = params.project_worktrees {
                env.project_worktrees = on;
            }
            // The whole record is replaced; an absent one changes nothing.
            if let Some(sessions) = params.sessions {
                env.sessions = Some(sessions);
            }
            if let Some(dir) = worktree_dir {
                env.worktree_dir = (!dir.is_empty()).then_some(dir);
            }
            match params.temporary {
                Some(true) => {
                    return Err(EnvironmentError::Invalid(
                        "an environment cannot be made temporary after it was created".into(),
                    ));
                }
                Some(false) => env.temporary = false,
                None => {}
            }
            Ok(())
        })
    }

    /// Turns the plugin `name` on or off for the environment `id` (it leaves the other list).
    pub fn set_plugin(
        &self,
        id: &str,
        name: &str,
        enabled: bool,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        self.change_one(id, |env| {
            let (add, remove) = if enabled {
                (&mut env.plugins.enabled, &mut env.plugins.disabled)
            } else {
                (&mut env.plugins.disabled, &mut env.plugins.enabled)
            };
            remove.retain(|entry| entry != name);
            if !add.iter().any(|entry| entry == name) {
                add.push(name.to_string());
            }
            Ok(())
        })
    }

    /// Records that the user dismissed the plugin suggestion `key` in the environment `id`.
    pub fn dismiss_suggestion(
        &self,
        id: &str,
        key: &str,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        self.change_one(id, |env| {
            let dismissed = &mut env.plugins.dismissed_suggestions;
            if !dismissed.iter().any(|entry| entry == key) {
                dismissed.push(key.to_string());
            }
            Ok(())
        })
    }

    /// Records that the user muted every plugin suggestion from the project folder `folder`
    /// (its canonical path) in the environment `id`.
    pub fn mute_suggestion_source(
        &self,
        id: &str,
        folder: &str,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        self.change_one(id, |env| {
            let muted = &mut env.plugins.muted_suggestion_sources;
            if !muted.iter().any(|entry| entry == folder) {
                muted.push(folder.to_string());
            }
            Ok(())
        })
    }

    /// Records an agent's session id.
    pub fn set_agent_session(
        &self,
        id: &str,
        agent_id: &str,
        session_id: Option<String>,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        self.change_one(id, |env| {
            let agent = find_agent(env, agent_id)?;
            agent.session_id = session_id;
            Ok(())
        })
    }

    /// Adds a persistent agent. Its name is unique in the environment (ignoring case).
    pub fn add_agent(
        &self,
        id: &str,
        name: &str,
        role: Option<&str>,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let name = valid_agent_name(name)?;
        let role = valid_role(role.unwrap_or_default())?;
        let agent_id = new_id().map_err(|error| EnvironmentError::Invalid(error.to_string()))?;
        let env = self.change_one(id, |env| {
            if env
                .agents
                .iter()
                .any(|agent| folded(&agent.name) == folded(&name))
            {
                return Err(EnvironmentError::Invalid(format!(
                    "{} already has an agent named {name:?}",
                    env.name
                )));
            }
            env.agents.push(EnvironmentAgent {
                id: agent_id.clone(),
                name: name.clone(),
                role: role.clone(),
                session_id: None,
                initiative: Initiative::Off,
                permissions: AgentPermissions::default(),
                model: None,
                start_error: None,
                permission_mode: Default::default(),
                effort: Default::default(),
                request_expiry_minutes: Default::default(),
                max_concurrent: Default::default(),
                max_per_day: Default::default(),
                status: Default::default(),
                deleted_at: Default::default(),
            });
            Ok(())
        })?;
        Ok(env
            .agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
            .expect("just added"))
    }

    /// Renames an agent or changes its role.
    pub fn update_agent(
        &self,
        id: &str,
        agent_id: &str,
        name: Option<&str>,
        role: Option<&str>,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let name = name.map(valid_agent_name).transpose()?;
        let role = role.map(valid_role).transpose()?;
        let env = self.change_one(id, |env| {
            if let Some(name) = &name
                && env
                    .agents
                    .iter()
                    .any(|a| a.id != agent_id && folded(&a.name) == folded(name))
            {
                return Err(EnvironmentError::Invalid(format!(
                    "{} already has an agent named {name:?}",
                    env.name
                )));
            }
            let agent = find_agent(env, agent_id)?;
            if let Some(name) = name {
                agent.name = name;
            }
            if let Some(role) = role {
                agent.role = role;
            }
            Ok(())
        })?;
        Ok(env
            .agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
            .expect("checked above"))
    }

    /// Sets how much initiative an agent takes.
    pub fn set_agent_initiative(
        &self,
        id: &str,
        agent_id: &str,
        initiative: Initiative,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let env = self.change_one(id, |env| {
            find_agent(env, agent_id)?.initiative = initiative;
            Ok(())
        })?;
        Ok(env
            .agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
            .expect("checked above"))
    }

    /// Sets the mode and effort an agent is fixed to; the outer `None` leaves one as it is, the
    /// inner `None` makes it follow the global setting.
    pub fn set_agent_run_settings(
        &self,
        id: &str,
        agent_id: &str,
        mode: Option<Option<String>>,
        effort: Option<Option<String>>,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let env = self.change_one(id, |env| {
            let agent = find_agent(env, agent_id)?;
            if let Some(mode) = mode {
                agent.permission_mode = mode;
            }
            if let Some(effort) = effort {
                agent.effort = effort;
            }
            Ok(())
        })?;
        env.agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
            .ok_or_else(|| EnvironmentError::NotFound(agent_id.to_string()))
    }

    /// Sets how long the requests of an agent's unattended turns wait; 0 goes back to the
    /// global setting.
    pub fn set_agent_request_expiry(
        &self,
        id: &str,
        agent_id: &str,
        minutes: u32,
    ) -> Result<(), EnvironmentError> {
        self.change_one(id, |env| {
            find_agent(env, agent_id)?.request_expiry_minutes = Some(minutes).filter(|m| *m > 0);
            Ok(())
        })?;
        Ok(())
    }

    /// Sets the model an agent runs on; `None` is the default model. The name is stored as
    /// given (see [`checked_agent_model`]) and looked up when the agent starts.
    pub fn set_agent_model(
        &self,
        id: &str,
        agent_id: &str,
        model: Option<String>,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let env = self.change_one(id, |env| {
            find_agent(env, agent_id)?.model = model;
            Ok(())
        })?;
        env.agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
            .ok_or_else(|| EnvironmentError::NotFound(agent_id.to_string()))
    }

    /// Replaces an agent's permission profile (checked and normalised first).
    /// Sets an agent's session limits; `None` leaves one as it is and 0 puts the default back.
    pub fn set_agent_limits(
        &self,
        id: &str,
        agent_id: &str,
        max_concurrent: Option<u32>,
        max_per_day: Option<u32>,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let env = self.change_one(id, |env| {
            let agent = find_agent(env, agent_id)?;
            for (kept, new) in [
                (&mut agent.max_concurrent, max_concurrent),
                (&mut agent.max_per_day, max_per_day),
            ] {
                if let Some(new) = new {
                    *kept = Some(new).filter(|new| *new > 0);
                }
            }
            Ok(())
        })?;
        Ok(env
            .agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
            .expect("checked above"))
    }

    pub fn set_agent_permissions(
        &self,
        id: &str,
        agent_id: &str,
        permissions: &AgentPermissions,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let permissions = crate::permissions::checked_agent_permissions(permissions)
            .map_err(EnvironmentError::Invalid)?;
        let env = self.change_one(id, |env| {
            find_agent(env, agent_id)?.permissions = permissions.clone();
            Ok(())
        })?;
        Ok(env
            .agents
            .into_iter()
            .find(|agent| agent.id == agent_id)
            .expect("checked above"))
    }

    /// The environment and agent with this agent id, wherever it is.
    pub fn find_agent_anywhere(
        &self,
        agent_id: &str,
    ) -> Option<(EnvironmentInfo, EnvironmentAgent)> {
        self.lock().iter().find_map(|env| {
            env.agents
                .iter()
                .find(|agent| agent.id == agent_id)
                .map(|agent| (env.clone(), agent.clone()))
        })
    }

    /// Puts a deleted agent back with its id and settings. Its name must still be free.
    pub fn restore_agent(
        &self,
        id: &str,
        mut restored: EnvironmentAgent,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        restored.status = None;
        restored.start_error = None;
        restored.deleted_at = None;
        self.change_one(id, |env| {
            if let Some(taken) = env.agents.iter().find(|agent| {
                agent.id == restored.id || folded(&agent.name) == folded(&restored.name)
            }) {
                return Err(EnvironmentError::Invalid(format!(
                    "{} already has an agent named {:?}; rename it before restoring",
                    env.name, taken.name
                )));
            }
            env.agents.push(restored);
            Ok(())
        })
    }

    /// Removes an agent and returns it (its session id says what to archive).
    pub fn remove_agent(
        &self,
        id: &str,
        agent_id: &str,
    ) -> Result<EnvironmentAgent, EnvironmentError> {
        let mut removed = None;
        self.change_one(id, |env| {
            let at = env
                .agents
                .iter()
                .position(|agent| agent.id == agent_id)
                .ok_or_else(|| EnvironmentError::NotFound(agent_id.to_string()))?;
            removed = Some(env.agents.remove(at));
            // The last agent's conversation goes with it: the deprecated switch must not bring
            // it back under new instructions. (Only the switch itself and a legacy turned-off
            // agent keep such a link.)
            if env.agents.is_empty() {
                env.agent_session_id = None;
            }
            Ok(())
        })?;
        Ok(removed.expect("removed above"))
    }

    pub fn delete(&self, id: &str) -> Result<(), EnvironmentError> {
        self.change(|list| {
            if list.iter().any(|env| env.id == id && env.builtin) {
                return Err(EnvironmentError::Invalid(
                    "Home is built in and cannot be deleted; rename it or remove its folders instead"
                        .into(),
                ));
            }
            let before = list.len();
            list.retain(|env| env.id != id);
            if list.len() == before {
                return Err(EnvironmentError::NotFound(id.to_string()));
            }
            Ok(())
        })
    }

    /// Deletes the environment `id` only when it is temporary, is not built in and has no
    /// persistent agent. Only the record goes: the folders, files and worktrees it names are
    /// not touched. Whether sessions still use it is the caller's to have checked. True when
    /// it was deleted.
    pub fn delete_temporary(&self, id: &str) -> Result<bool, EnvironmentError> {
        let mut gone = false;
        let result = self.change(|list| {
            let before = list.len();
            list.retain(|env| {
                !(env.id == id && env.temporary && !env.builtin && env.agents.is_empty())
            });
            gone = list.len() != before;
            Ok(())
        });
        result.map(|()| gone)
    }

    /// The ids of the temporary environments (not built in, no persistent agent).
    pub fn temporary_ids(&self) -> Vec<String> {
        self.lock()
            .iter()
            .filter(|env| env.temporary && !env.builtin && env.agents.is_empty())
            .map(|env| env.id.clone())
            .collect()
    }

    /// Adds an existing folder; one already in the environment is left where it is.
    pub fn add_folder(&self, id: &str, folder: &str) -> Result<EnvironmentInfo, EnvironmentError> {
        self.add_folder_stored(id, folder, None)
            .map(|(env, ..)| env)
    }

    /// [`Self::add_folder`], also returning the folder as the store resolved it and whether this
    /// call added it (false when the environment already had it), so a caller can tell what its
    /// own call kept. With a `guard`, the resolved folder is checked by it before anything is
    /// saved, and a folder it names a reason for is refused ([`EnvironmentError::Refused`]): the
    /// check sits beside the write, so no caller that passes one can skip it.
    pub fn add_folder_stored(
        &self,
        id: &str,
        folder: &str,
        guard: Option<FolderGuard<'_>>,
    ) -> Result<(EnvironmentInfo, String, bool), EnvironmentError> {
        let runtime = self
            .get(id)
            .ok_or_else(|| EnvironmentError::NotFound(id.to_string()))?
            .runtime;
        let given = folder;
        let folder = folder_for(&runtime, folder)?;
        if let Some(reason) = guard.and_then(|guard| guard(given, &folder)) {
            return Err(EnvironmentError::Refused(reason));
        }
        let stored = folder.clone();
        let mut added = false;
        let env = self.change_one(id, |env| {
            if !env
                .folders
                .iter()
                .any(|known| same_in(&runtime, known, &folder))
            {
                env.folders.push(folder);
                added = true;
            }
            Ok(())
        })?;
        Ok((env, stored, added))
    }

    /// Removes a folder (compared as the same folder, whatever its spelling). The folder need
    /// not exist any more.
    pub fn remove_folder(
        &self,
        id: &str,
        folder: &str,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        self.change_one(id, |env| {
            let before = env.folders.len();
            let runtime = env.runtime.clone();
            let folder = match runtime {
                EnvironmentRuntime::Wsl { .. } => wsl_path(folder),
                _ => folder.to_string(),
            };
            // A WSL folder on a Windows drive is kept as it resolved; one saved before that, as
            // it was written.
            let resolved = match runtime {
                EnvironmentRuntime::Wsl { .. } => resolved_wsl_folder(&folder),
                _ => None,
            };
            env.folders.retain(|known| {
                !same_in(&runtime, known, &folder)
                    && !resolved
                        .as_deref()
                        .is_some_and(|resolved| same_in(&runtime, known, resolved))
            });
            if env.folders.len() == before {
                return Err(EnvironmentError::Invalid(format!(
                    "{folder} is not a folder of {}",
                    env.name
                )));
            }
            Ok(())
        })
    }

    /// The environment whose working directory is `folder`, created (named after the folder)
    /// when there is none. This is how a bare project folder becomes an environment.
    pub fn for_folder(&self, folder: &str) -> Result<EnvironmentInfo, EnvironmentError> {
        if let Some(env) = self.existing_for_folder(folder)? {
            return Ok(env);
        }
        self.create_for_folder(folder, None)
    }

    /// Like [`Self::for_folder`], and says whether the environment was made now: one made now is
    /// temporary when `temporary`; one that already had the folder is returned as it is and
    /// never becomes temporary.
    pub fn for_folder_marked(
        &self,
        folder: &str,
        temporary: bool,
        guard: Option<FolderGuard<'_>>,
    ) -> Result<(EnvironmentInfo, bool), EnvironmentError> {
        if let Some(env) = self.existing_for_folder(folder)? {
            guard_first_folder(&env, guard)?;
            return Ok((env, false));
        }
        Ok((self.create_for_folder_as(folder, temporary, guard)?, true))
    }

    /// Creates an environment named after `folder`, without looking for one first.
    fn create_for_folder(
        &self,
        folder: &str,
        guard: Option<FolderGuard<'_>>,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        self.create_for_folder_as(folder, false, guard)
    }

    fn create_for_folder_as(
        &self,
        folder: &str,
        temporary: bool,
        guard: Option<FolderGuard<'_>>,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        let folder = existing_folder(folder)?;
        let name = Path::new(&folder)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| folder.clone());
        // The guard judges the folder the store keeps, resolved by the call that saves it.
        self.create_guarded(
            EnvironmentCreateParams {
                name,
                folders: vec![folder],
                temporary: temporary.then_some(true),
                ..EnvironmentCreateParams::default()
            },
            guard,
        )
    }

    /// The environment whose working directory is `folder`, if there is one: nothing is created.
    pub fn existing_for_folder(
        &self,
        folder: &str,
    ) -> Result<Option<EnvironmentInfo>, EnvironmentError> {
        let folder = existing_folder(folder)?;
        // Home is not a project's environment, even once it has been given this folder.
        Ok(self
            .lock()
            .iter()
            .find(|env| {
                !env.builtin
                    && env
                        .folders
                        .first()
                        .is_some_and(|first| same(first, &folder))
            })
            .cloned())
    }

    /// The environment of `folder` for an evaluation run, which is to call [`Self::release_run`]
    /// with its id when it ends. A folder that has an environment uses it; any other gets one
    /// made for the runs only. Runs on the same new folder share the one made (the first
    /// creates it, under the lock the others wait on), and it is deleted when the last of them
    /// releases it.
    pub fn claim_for_run(
        &self,
        folder: &str,
        guard: Option<FolderGuard<'_>>,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        let mut made = self
            .run_made
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(env) = self.existing_for_folder(folder)? {
            guard_first_folder(&env, guard)?;
            if let Some(users) = made.get_mut(&env.id) {
                *users += 1;
            }
            return Ok(env);
        }
        // Created here, never looked up again: only an environment this call made is marked, so
        // one the user made in between (a lost race gives two, which is harmless) is never
        // taken for the run's and deleted.
        let env = self.create_for_folder(folder, guard)?;
        made.insert(env.id.clone(), 1);
        write_run_made(&self.path, &made.keys().cloned().collect());
        Ok(env)
    }

    /// Ends a run's use of the environment [`Self::claim_for_run`] gave it: one the run made is
    /// deleted once no run uses it. Any other environment is left alone.
    pub fn release_run(&self, id: &str) {
        let mut made = self
            .run_made
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(users) = made.get_mut(id) else {
            return;
        };
        *users -= 1;
        if *users > 0 {
            return;
        }
        made.remove(id);
        let _ = self.delete(id);
        write_run_made(&self.path, &made.keys().cloned().collect());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<EnvironmentInfo>> {
        self.list
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Applies `edit` to a copy, saves it, then makes it visible.
    fn change(
        &self,
        edit: impl FnOnce(&mut Vec<EnvironmentInfo>) -> Result<(), EnvironmentError>,
    ) -> Result<(), EnvironmentError> {
        if let Some(reason) = &self.read_only {
            return Err(EnvironmentError::ReadOnly(reason.clone()));
        }
        let mut list = self.lock();
        let mut next = list.clone();
        edit(&mut next)?;
        next.iter_mut().for_each(normalize);
        save(&self.path, &next).map_err(EnvironmentError::Save)?;
        *list = next;
        Ok(())
    }

    fn change_one(
        &self,
        id: &str,
        edit: impl FnOnce(&mut EnvironmentInfo) -> Result<(), EnvironmentError>,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        let mut changed = None;
        self.change(|list| {
            let env = list
                .iter_mut()
                .find(|env| env.id == id)
                .ok_or_else(|| EnvironmentError::NotFound(id.to_string()))?;
            edit(env)?;
            // A user's edit (a name, a folder, a plugin) makes the environment theirs: it is no
            // longer deleted with its last session. The MCP harness never goes through here.
            env.temporary = false;
            normalize(env);
            changed = Some(env.clone());
            Ok(())
        })?;
        // The user changed it (an edit, a folder, an agent): it is theirs now, so neither the
        // end of the run nor the next start deletes it.
        {
            let mut made = self
                .run_made
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if made.remove(id).is_some() {
                write_run_made(&self.path, &made.keys().cloned().collect());
            }
        }
        Ok(changed.expect("set when the change succeeds"))
    }
}

fn save(path: &Path, list: &[EnvironmentInfo]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(&serde_json::json!({ "environments": list }))
        .map_err(std::io::Error::other)?;
    let temporary = path.with_extension("json.tmp");
    imperium_api::fs::replace_file(path, &temporary, text)
}

/// An environment's worktree folder, trimmed: empty (which clears it) or an absolute path.
fn valid_worktree_dir(dir: String) -> Result<String, EnvironmentError> {
    let dir = dir.trim();
    if !dir.is_empty() && !Path::new(dir).is_absolute() {
        return Err(EnvironmentError::Invalid(format!(
            "the worktree folder {dir:?} must be an absolute path"
        )));
    }
    Ok(dir.to_string())
}

/// A runtime with its fields trimmed and checked: names that are empty, contain spaces, or
/// start with `-` (which the client programs would read as an option) are refused.
fn valid_runtime(runtime: EnvironmentRuntime) -> Result<EnvironmentRuntime, EnvironmentError> {
    let word = |what: &str, value: &str| -> Result<String, EnvironmentError> {
        let value = value.trim();
        if value.is_empty() || value.starts_with('-') || value.chars().any(char::is_whitespace) {
            return Err(EnvironmentError::Invalid(format!(
                "{value:?} is not a valid {what}"
            )));
        }
        Ok(value.to_string())
    };
    Ok(match runtime {
        EnvironmentRuntime::Local => EnvironmentRuntime::Local,
        EnvironmentRuntime::Docker { image, container } => EnvironmentRuntime::Docker {
            image: word("Docker image", &image)?,
            container: container
                .filter(|container| !container.trim().is_empty())
                .map(|container| word("container name", &container))
                .transpose()?,
        },
        EnvironmentRuntime::Wsl { distro } => EnvironmentRuntime::Wsl {
            distro: word("WSL distribution", &distro)?,
        },
        EnvironmentRuntime::Ssh { host } => EnvironmentRuntime::Ssh {
            host: word("SSH host", &host)?,
        },
    })
}

/// The folder a session is narrowed to: `sub` (absolute, or relative to the first of `folders`)
/// must lie inside one of the environment's `folders`. On this machine it must be an existing
/// folder and links are resolved, so `..` and a link cannot lead out; in a remote runtime it is
/// a path as written, with `.` and `..` resolved.
pub(crate) fn narrowed_folder(
    runtime: &EnvironmentRuntime,
    folders: &[String],
    sub: &str,
) -> Result<String, EnvironmentError> {
    let sub = sub.trim();
    let Some(first) = folders.first() else {
        return Err(EnvironmentError::Invalid(
            "the environment has no folders to narrow a session to".into(),
        ));
    };
    if sub.is_empty() {
        return Err(EnvironmentError::Invalid("the subfolder is empty".into()));
    }
    let outside =
        || EnvironmentError::Invalid(format!("{sub} is not inside any folder of the environment"));
    if runtime.is_remote() {
        let written = match runtime {
            EnvironmentRuntime::Wsl { .. } => wsl_path(sub),
            _ => sub.to_string(),
        };
        let joined = if written.starts_with('/') {
            written
        } else {
            format!("{}/{written}", first.trim_end_matches('/'))
        };
        let resolved = normalize_posix(&joined).ok_or_else(outside)?;
        let inside = |path: &str| {
            folders.iter().any(|folder| {
                let folder = folder.trim_end_matches('/');
                path == folder || path.starts_with(&format!("{folder}/"))
            })
        };
        if inside(&resolved) {
            return Ok(resolved);
        }
        // The environment keeps a WSL folder on a Windows drive as it resolved.
        return match runtime {
            EnvironmentRuntime::Wsl { .. } => resolved_wsl_folder(&resolved),
            _ => None,
        }
        .filter(|path| inside(path))
        .ok_or_else(outside);
    }
    let candidate = if Path::new(sub).is_absolute() {
        PathBuf::from(sub)
    } else {
        Path::new(first).join(sub)
    };
    let resolved = existing_folder(&candidate.to_string_lossy())?;
    let canonical = Path::new(&resolved)
        .canonicalize()
        .map_err(|error| EnvironmentError::Folder(sub.to_string(), error))?;
    let inside = folders.iter().any(|folder| {
        Path::new(folder)
            .canonicalize()
            .is_ok_and(|folder| canonical.starts_with(folder))
    });
    if inside { Ok(resolved) } else { Err(outside()) }
}

/// Judges the folder an existing environment was found by (its first, the working directory)
/// with `guard`, as a folder the caller is about to be given: a link flipped between the
/// caller's own check and this lookup cannot hand over an environment on a protected folder.
fn guard_first_folder(
    env: &EnvironmentInfo,
    guard: Option<FolderGuard<'_>>,
) -> Result<(), EnvironmentError> {
    match (guard, env.folders.first()) {
        (Some(guard), Some(first)) => match guard(first, first) {
            Some(reason) => Err(EnvironmentError::Refused(reason)),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// A folder as the environment keeps it: an existing local folder, or for a remote runtime an
/// absolute path inside it (for WSL, resolved where it is a folder of a Windows drive).
fn folder_for(runtime: &EnvironmentRuntime, folder: &str) -> Result<String, EnvironmentError> {
    if !runtime.is_remote() {
        return existing_folder(folder);
    }
    let written = match runtime {
        EnvironmentRuntime::Wsl { .. } => wsl_path(folder),
        _ => folder.trim().to_string(),
    };
    let written = normalize_posix(&written).ok_or_else(|| {
        EnvironmentError::Invalid(format!(
            "{folder} is not an absolute path inside the runtime (such as /home/me/project)"
        ))
    })?;
    let resolved = match runtime {
        EnvironmentRuntime::Wsl { .. } => resolved_wsl_folder(&written),
        _ => None,
    };
    Ok(resolved.unwrap_or(written))
}

/// Whether two folders are the same: compared as written for a remote runtime.
fn same_in(runtime: &EnvironmentRuntime, a: &str, b: &str) -> bool {
    if runtime.is_remote() {
        let normal = |path: &str| normalize_posix(path).unwrap_or_else(|| path.to_string());
        return normal(a) == normal(b);
    }
    same(a, b)
}

/// Keeps the deprecated fields in step with the agents.
///
/// With agents, `agent_session_id` is the first agent's session. Without, it is left as it is:
/// an environment saved with its persistent agent turned off keeps the (archived) session's id,
/// and turning the deprecated switch on again continues that session.
fn normalize(env: &mut EnvironmentInfo) {
    // A record that follows Settings in everything is no record.
    if let Some(sessions) = &mut env.sessions {
        sessions.profile = sessions
            .profile
            .take()
            .map(|profile| profile.trim().to_string())
            .filter(|profile| !profile.is_empty());
        if *sessions == EnvironmentSessionDefaults::default() {
            env.sessions = None;
        }
    }
    env.persistent_agent = !env.agents.is_empty();
    if let Some(first) = env.agents.first() {
        env.agent_session_id = first.session_id.clone();
    }
}

/// An environment saved with the old single persistent agent gets it as an agent.
fn migrate_legacy_agent(env: &mut EnvironmentInfo) -> bool {
    if env.persistent_agent
        && env.agents.is_empty()
        && let Ok(agent) = default_agent(env.agent_session_id.take())
    {
        env.agents.push(agent);
        return true;
    }
    false
}

const DEFAULT_AGENT_NAME: &str = "Persistent agent";

fn default_agent(session_id: Option<String>) -> Result<EnvironmentAgent, getrandom::Error> {
    Ok(EnvironmentAgent {
        id: new_id()?,
        name: DEFAULT_AGENT_NAME.into(),
        role: String::new(),
        session_id,
        initiative: Initiative::Off,
        permissions: AgentPermissions::default(),
        model: None,
        start_error: None,
        permission_mode: Default::default(),
        effort: Default::default(),
        request_expiry_minutes: Default::default(),
        max_concurrent: Default::default(),
        max_per_day: Default::default(),
        status: Default::default(),
        deleted_at: Default::default(),
    })
}

/// Adds the default agent for the deprecated switch, continuing the session a turned-off
/// persistent agent left behind, if any.
fn add_default_agent(env: &mut EnvironmentInfo) -> Result<(), EnvironmentError> {
    let agent = default_agent(env.agent_session_id.take())
        .map_err(|error| EnvironmentError::Invalid(error.to_string()))?;
    env.agents.push(agent);
    Ok(())
}

/// The deprecated switch off: removes the default agent, and only that. More than one agent, or
/// an agent with a role, is somebody's setup that a switch must not delete: the caller is told to
/// use `environments.agent_delete`.
fn remove_default_agent(env: &mut EnvironmentInfo) -> Result<(), EnvironmentError> {
    if env.agents.is_empty() {
        return Ok(());
    }
    if env.agents.len() > 1 || env.agents.iter().any(|agent| !agent.role.is_empty()) {
        return Err(EnvironmentError::Invalid(format!(
            "{} has {} agent(s) set up by name or role; persistent_agent is deprecated and cannot \
             remove them. Delete them with environments.agent_delete",
            env.name,
            env.agents.len()
        )));
    }
    if env.agents[0].name != DEFAULT_AGENT_NAME {
        return Err(EnvironmentError::Invalid(format!(
            "{} has an agent named {:?}, not the default {DEFAULT_AGENT_NAME:?}; delete it with \
             environments.agent_delete",
            env.name, env.agents[0].name
        )));
    }
    // Its session stays linked, so turning the switch on again continues it.
    env.agent_session_id = env.agents.remove(0).session_id;
    Ok(())
}

fn find_agent<'a>(
    env: &'a mut EnvironmentInfo,
    agent_id: &str,
) -> Result<&'a mut EnvironmentAgent, EnvironmentError> {
    env.agents
        .iter_mut()
        .find(|agent| agent.id == agent_id)
        .ok_or_else(|| EnvironmentError::NotFound(agent_id.to_string()))
}

/// Whether `c` has no place in a name: a control character (line breaks and tabs included), the
/// Unicode line and paragraph separators, or a bidirectional control or mark, which can make a
/// name read differently from what it is.
fn hidden_in_names(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}'
                | '\u{2029}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{061C}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

const HIDDEN_IN_NAME: &str = "line breaks, bidirectional controls or other control characters";

fn valid_agent_name(name: &str) -> Result<String, EnvironmentError> {
    // Looked at as written, before the edges are trimmed: a separator at the edge is refused
    // too, not quietly dropped.
    if name.chars().any(hidden_in_names) {
        return Err(EnvironmentError::Invalid(format!(
            "an agent's name cannot contain {HIDDEN_IN_NAME}"
        )));
    }
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(EnvironmentError::Invalid(
            "an agent needs a name of 1 to 60 characters".into(),
        ));
    }
    Ok(name.to_string())
}

/// The agents waiting for their first start to be retitled, kept beside the environments.
fn pending_path(environments: &Path) -> PathBuf {
    environments.with_file_name("agents-to-retitle.json")
}

fn run_made_path(environments: &Path) -> PathBuf {
    environments.with_file_name("environments-run-made.json")
}

fn read_run_made(environments: &Path) -> std::collections::HashSet<String> {
    std::fs::read_to_string(run_made_path(environments))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .map(|ids| ids.into_iter().collect())
        .unwrap_or_default()
}

fn write_run_made(environments: &Path, ids: &std::collections::HashSet<String>) {
    let path = run_made_path(environments);
    let result = if ids.is_empty() {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    } else {
        let mut sorted: Vec<&String> = ids.iter().collect();
        sorted.sort();
        serde_json::to_string(&sorted)
            .map_err(std::io::Error::other)
            .and_then(|text| std::fs::write(&path, text))
    };
    if let Err(error) = result {
        tracing::warn!(path = %path.display(), %error, "could not record the environments evaluation runs made");
    }
}

fn read_pending(environments: &Path) -> std::collections::HashSet<String> {
    std::fs::read_to_string(pending_path(environments))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .map(|ids| ids.into_iter().collect())
        .unwrap_or_default()
}

fn write_pending(environments: &Path, pending: &std::collections::HashSet<String>) {
    let path = pending_path(environments);
    let result = if pending.is_empty() {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    } else {
        let mut ids: Vec<&String> = pending.iter().collect();
        ids.sort();
        serde_json::to_string(&ids)
            .map_err(std::io::Error::other)
            .and_then(|text| std::fs::write(&path, text))
    };
    if let Err(error) = result {
        tracing::warn!(path = %path.display(), %error, "could not record the agents still to retitle");
    }
}

/// A name as compared for uniqueness: trimmed and lower-cased with Unicode rules, as the
/// desktop does.
fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

fn valid_role(role: &str) -> Result<String, EnvironmentError> {
    let role = role.trim();
    if role.chars().count() > 4000 {
        return Err(EnvironmentError::Invalid(
            "an agent's role is at most 4000 characters".into(),
        ));
    }
    if role
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(EnvironmentError::Invalid(
            "an agent's role cannot contain control characters".into(),
        ));
    }
    Ok(role.to_string())
}

/// An agent's model name as stored: trimmed, `None` for an empty one (the default model).
pub(crate) fn checked_agent_model(name: &str) -> Result<Option<String>, EnvironmentError> {
    let name = name.trim();
    if name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(EnvironmentError::Invalid(
            "an agent's model is a model name of at most 200 characters, without control characters"
                .into(),
        ));
    }
    Ok((!name.is_empty()).then(|| name.to_string()))
}

fn valid_name(name: &str) -> Result<String, EnvironmentError> {
    if name.chars().any(hidden_in_names) {
        return Err(EnvironmentError::Invalid(format!(
            "an environment's name cannot contain {HIDDEN_IN_NAME}"
        )));
    }
    let name = name.trim();
    if name.is_empty() {
        return Err(EnvironmentError::Invalid(
            "an environment needs a name".into(),
        ));
    }
    Ok(name.to_string())
}

/// An existing directory, as people write it (absolute, without Windows' `\\?\` prefix).
fn existing_folder(folder: &str) -> Result<String, EnvironmentError> {
    let path = Path::new(folder.trim());
    if !path.is_absolute() {
        return Err(EnvironmentError::Invalid(format!(
            "{folder} is not an absolute path"
        )));
    }
    let canonical = path
        .canonicalize()
        .map_err(|error| EnvironmentError::Folder(folder.to_string(), error))?;
    if !canonical.is_dir() {
        return Err(EnvironmentError::Invalid(format!(
            "{folder} is not a folder"
        )));
    }
    Ok(plain(&canonical))
}

fn plain(path: &Path) -> String {
    let shown = path.display().to_string();
    match shown.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
        _ => shown,
    }
}

/// Whether two paths name the same folder: equal once canonical, or (for folders that no longer
/// exist) equal as written, ignoring separators, a trailing separator, and case on Windows.
fn same(a: &str, b: &str) -> bool {
    match (Path::new(a).canonicalize(), Path::new(b).canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => {
            let normal = |path: &str| {
                let path = path.replace('\\', "/");
                let path = path.trim_end_matches('/').to_string();
                if cfg!(windows) {
                    path.to_lowercase()
                } else {
                    path
                }
            };
            normal(a) == normal(b)
        }
    }
}

fn new_id() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether `name` is shaped like an id [`new_id`] makes, in either case (a file system may fold it).
pub(crate) fn is_generated_id(name: &str) -> bool {
    name.len() == 12 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_id_is_recognised_as_generated() {
        assert!(is_generated_id(&new_id().unwrap()));
        assert!(!is_generated_id("project-name"));
    }

    fn store(dir: &Path) -> Environments {
        Environments::load(dir.join("environments.json"))
    }

    #[test]
    fn an_agent_saved_before_it_had_a_model_loads_unchanged_and_keeps_a_chosen_one() {
        let data = tempfile::tempdir().unwrap();
        // As the daemon wrote it before an agent had a model.
        let saved = r#"{"environments":[{"id":"e1","name":"Work","folders":["/srv/app"],
            "agents":[{"id":"a1","name":"Planner","role":"Plan.","session_id":"s1",
            "initiative":"suggest","permissions":{"mcp":"none","mcp_servers":[],
            "plugins":"all","plugin_names":[],"local_files_only":false}}]}]}"#;
        std::fs::write(data.path().join("environments.json"), saved).unwrap();
        let environments = store(data.path());
        let agent = environments.get("e1").unwrap().agents.remove(0);
        assert_eq!(agent.model, None);
        assert_eq!(
            (
                agent.name.as_str(),
                agent.role.as_str(),
                agent.session_id.as_deref()
            ),
            ("Planner", "Plan.", Some("s1"))
        );
        assert_eq!(agent.initiative, Initiative::Suggest);
        assert_eq!(
            agent.permissions.mcp,
            imperium_protocol::agents::ToolAccess::None
        );

        environments
            .set_agent_model("e1", "a1", Some("fake:other".into()))
            .unwrap();
        let reloaded = store(data.path()).get("e1").unwrap().agents.remove(0);
        assert_eq!(reloaded.model.as_deref(), Some("fake:other"));
        assert_eq!(reloaded.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn a_call_says_whether_it_added_the_folder_or_found_it_there() {
        let data = tempfile::tempdir().unwrap();
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let envs = store(data.path());
        let env = new(&envs, "Work", None, &[path(&one)]).unwrap();
        let (_, _, added) = envs.add_folder_stored(&env.id, &path(&two), None).unwrap();
        assert!(added);
        let again = format!("{}{}", path(&two), std::path::MAIN_SEPARATOR);
        let (kept, stored, added) = envs.add_folder_stored(&env.id, &again, None).unwrap();
        assert!(!added, "an existing folder is not this call's to roll back");
        // The store keeps the canonical folder (on macOS a temp dir under /var is /private/var).
        let canonical = plain(&two.path().canonicalize().unwrap());
        assert_eq!((kept.folders.len(), stored), (2, canonical));
    }

    #[test]
    fn environments_a_run_made_are_swept_at_startup_and_others_kept() {
        let data = tempfile::tempdir().unwrap();
        let kept_folder = tempfile::tempdir().unwrap();
        let run_folder = tempfile::tempdir().unwrap();
        let (kept, run) = {
            let envs = store(data.path());
            let kept = new(&envs, "kept", None, &[path(&kept_folder)]).unwrap();
            // A daemon that dies mid-run: the run's environment is saved and marked.
            let run = envs.claim_for_run(&path(&run_folder), None).unwrap();
            (kept, run)
        };
        assert!(data.path().join("environments-run-made.json").exists());
        let envs = store(data.path());
        assert!(envs.get(&run.id).is_none(), "the run's environment is gone");
        assert!(envs.get(&kept.id).is_some(), "the user's is untouched");
        assert!(envs.get(HOME_ID).is_some());
        assert!(!data.path().join("environments-run-made.json").exists());
        // And it stays gone on the next start.
        assert!(store(data.path()).get(&run.id).is_none());
    }

    #[test]
    fn runs_on_one_new_folder_share_its_environment_until_the_last_ends() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let envs = std::sync::Arc::new(store(data.path()));
        let folder = path(&folder);
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let (envs, folder) = (std::sync::Arc::clone(&envs), folder.clone());
                std::thread::spawn(move || envs.claim_for_run(&folder, None).unwrap().id)
            })
            .collect();
        let claims: Vec<String> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert!(claims.iter().all(|id| *id == claims[0]), "one environment");
        assert_eq!(envs.list().len(), 2, "Home and the one made");
        for _ in 0..7 {
            envs.release_run(&claims[0]);
            assert!(envs.get(&claims[0]).is_some(), "still used by another run");
        }
        envs.release_run(&claims[0]);
        assert!(envs.get(&claims[0]).is_none(), "deleted by the last run");
        assert!(!data.path().join("environments-run-made.json").exists());
    }

    #[test]
    fn an_environment_the_user_changed_is_no_longer_the_runs_to_delete() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let extra = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let claimed = envs.claim_for_run(&path(&folder), None).unwrap();
        envs.add_folder(&claimed.id, &path(&extra)).unwrap();
        assert!(
            !data.path().join("environments-run-made.json").exists(),
            "no longer marked"
        );
        envs.release_run(&claimed.id);
        assert!(
            envs.get(&claimed.id).is_some(),
            "kept at the end of the run"
        );
        assert!(
            store(data.path()).get(&claimed.id).is_some(),
            "kept at the next start"
        );
    }

    #[test]
    fn only_a_temporary_environment_is_deleted_as_temporary_and_it_survives_a_reload() {
        let data = tempfile::tempdir().unwrap();
        let (temp_folder, mine_folder) =
            (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(temp_folder.path().join("keep.txt"), "mine").unwrap();
        let envs = store(data.path());
        let mine = new(&envs, "mine", None, &[path(&mine_folder)]).unwrap();
        let (temp, made) = envs
            .for_folder_marked(&path(&temp_folder), true, None)
            .unwrap();
        assert!(made && temp.temporary);
        // A folder that has an environment gets it back as it is, never marked.
        let (again, made) = envs
            .for_folder_marked(&path(&mine_folder), true, None)
            .unwrap();
        assert!(!made && !again.temporary && again.id == mine.id);
        // Marked on disk: a new store reads it back.
        assert_eq!(store(data.path()).temporary_ids(), vec![temp.id.clone()]);
        assert!(
            !envs.delete_temporary(&mine.id).unwrap(),
            "the user's stays"
        );
        assert!(!envs.delete_temporary(HOME_ID).unwrap(), "Home stays");
        assert!(envs.delete_temporary(&temp.id).unwrap());
        assert!(envs.get(&temp.id).is_none() && envs.get(&mine.id).is_some());
        assert!(
            temp_folder.path().join("keep.txt").exists(),
            "files untouched"
        );
    }

    #[test]
    fn a_run_on_a_folder_that_has_an_environment_never_deletes_it() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let mine = new(&envs, "mine", None, &[path(&folder)]).unwrap();
        let claimed = envs.claim_for_run(&path(&folder), None).unwrap();
        assert_eq!(claimed.id, mine.id);
        envs.release_run(&claimed.id);
        assert!(envs.get(&mine.id).is_some());
    }

    fn path(dir: &tempfile::TempDir) -> String {
        dir.path().to_string_lossy().into_owned()
    }

    fn new(
        envs: &Environments,
        name: &str,
        icon: Option<String>,
        folders: &[String],
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        envs.create(EnvironmentCreateParams {
            name: name.into(),
            icon,
            folders: folders.to_vec(),
            ..EnvironmentCreateParams::default()
        })
    }

    fn remote(
        envs: &Environments,
        runtime: EnvironmentRuntime,
        folders: &[&str],
    ) -> EnvironmentInfo {
        envs.create(EnvironmentCreateParams {
            name: "Remote".into(),
            folders: folders.iter().map(|folder| folder.to_string()).collect(),
            runtime: Some(runtime),
            ..EnvironmentCreateParams::default()
        })
        .unwrap()
    }

    #[test]
    fn remote_folders_are_paths_inside_the_runtime() {
        let data = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let ssh = remote(
            &envs,
            EnvironmentRuntime::Ssh {
                host: " me@box:22 ".into(),
            },
            &["/srv/app/", "/srv/app", "/home/me/../me/notes"],
        );
        assert_eq!(
            ssh.runtime,
            EnvironmentRuntime::Ssh {
                host: "me@box:22".into()
            }
        );
        assert_eq!(ssh.folders, ["/srv/app", "/home/me/notes"]);
        assert!(envs.add_folder(&ssh.id, "relative").is_err());
        let wsl = remote(
            &envs,
            EnvironmentRuntime::Wsl {
                distro: "Ubuntu".into(),
            },
            &[r"C:\work\app"],
        );
        assert_eq!(wsl.folders, ["/mnt/c/work/app"]);
        let wsl = envs.remove_folder(&wsl.id, r"C:\work\app").unwrap();
        assert!(wsl.folders.is_empty());

        // Switching a local environment to WSL translates its folders.
        let local = tempfile::tempdir().unwrap();
        let env = new(&envs, "Local", None, &[path(&local)]).unwrap();
        let switched = envs
            .update(EnvironmentUpdateParams {
                id: env.id.clone(),
                runtime: Some(EnvironmentRuntime::Wsl {
                    distro: "Ubuntu".into(),
                }),
                persistent_agent: Some(true),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
        assert!(switched.persistent_agent);
        if cfg!(windows) {
            assert!(
                switched.folders[0].starts_with("/mnt/"),
                "{:?}",
                switched.folders
            );
        }
        // A Docker image keeps local folders.
        let docker = remote(
            &envs,
            EnvironmentRuntime::Docker {
                image: "rust:1".into(),
                container: Some(" ".into()),
            },
            &[&path(&local)],
        );
        assert_eq!(
            docker.runtime,
            EnvironmentRuntime::Docker {
                image: "rust:1".into(),
                container: None
            }
        );
        for bad in [
            EnvironmentRuntime::Ssh {
                host: "-oProxyCommand=x".into(),
            },
            EnvironmentRuntime::Wsl { distro: "".into() },
            EnvironmentRuntime::Docker {
                image: "a b".into(),
                container: None,
            },
        ] {
            assert!(
                envs.create(EnvironmentCreateParams {
                    name: "bad".into(),
                    runtime: Some(bad),
                    ..EnvironmentCreateParams::default()
                })
                .is_err()
            );
        }
        // Saved and read back.
        assert_eq!(store(data.path()).list(), envs.list());
    }

    #[test]
    fn environments_are_created_changed_and_kept_on_disk() {
        let data = tempfile::tempdir().unwrap();
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let env = new(&envs, " Work ", Some("code".into()), &[path(&one)]).unwrap();
        assert_eq!(env.name, "Work");
        assert_eq!(env.folders.len(), 1);

        let env = envs.add_folder(&env.id, &path(&two)).unwrap();
        assert_eq!(env.folders.len(), 2);
        // The same folder spelled differently is not added twice.
        let again = format!("{}{}", path(&two), std::path::MAIN_SEPARATOR);
        assert_eq!(envs.add_folder(&env.id, &again).unwrap().folders.len(), 2);
        let other = new(&envs, "Other", None, &[]).unwrap();
        let renamed = envs
            .update(EnvironmentUpdateParams {
                id: env.id.clone(),
                name: Some("Day job".into()),
                color: Some("#2f6fdb".into()),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
        assert_eq!(renamed.name, "Day job");
        assert_eq!(renamed.icon.as_deref(), Some("code"));
        assert_eq!(renamed.color.as_deref(), Some("#2f6fdb"));

        // A fresh store reads what was saved.
        let reloaded = store(data.path());
        assert_eq!(reloaded.list(), envs.list());
        assert_eq!(reloaded.find("day JOB").unwrap().id, env.id);

        let env = reloaded.remove_folder(&env.id, &path(&one)).unwrap();
        assert_eq!(env.folders, vec![existing_folder(&path(&two)).unwrap()]);
        assert!(reloaded.remove_folder(&env.id, &path(&one)).is_err());
        reloaded.delete(&other.id).unwrap();
        assert!(matches!(
            reloaded.delete(&other.id),
            Err(EnvironmentError::NotFound(_))
        ));
        // Home and the one left.
        assert_eq!(store(data.path()).list().len(), 2);
    }

    #[test]
    fn the_default_pet_is_set_changed_and_cleared() {
        let data = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let plain = new(&envs, "Plain", None, &[]).unwrap();
        assert_eq!(plain.pet, None);
        let env = envs
            .create(EnvironmentCreateParams {
                name: "Pets".into(),
                pet: Some("pixel-clawd".into()),
                ..EnvironmentCreateParams::default()
            })
            .unwrap();
        assert_eq!(env.pet.as_deref(), Some("pixel-clawd"));
        // A fresh store reads it back; an update that leaves it out keeps it.
        let reloaded = store(data.path());
        assert_eq!(
            reloaded.get(&env.id).unwrap().pet.as_deref(),
            Some("pixel-clawd")
        );
        let renamed = reloaded
            .update(EnvironmentUpdateParams {
                id: env.id.clone(),
                name: Some("Renamed".into()),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
        assert_eq!(renamed.pet.as_deref(), Some("pixel-clawd"));
        let changed = reloaded
            .update(EnvironmentUpdateParams {
                id: env.id.clone(),
                pet: Some("other".into()),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
        assert_eq!(changed.pet.as_deref(), Some("other"));
        let cleared = reloaded
            .update(EnvironmentUpdateParams {
                id: env.id,
                pet: Some(String::new()),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
        assert_eq!(cleared.pet, None);
        assert_eq!(store(data.path()).list()[2].pet, None);
    }

    #[test]
    fn bad_names_and_folders_are_refused() {
        let data = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        assert!(new(&envs, "  ", None, &[]).is_err());
        assert!(new(&envs, "x", None, &["relative".into()]).is_err());
        let missing = data.path().join("missing").to_string_lossy().into_owned();
        assert!(matches!(
            new(&envs, "x", None, &[missing]),
            Err(EnvironmentError::Folder(..))
        ));
        assert_eq!(
            envs.list().len(),
            1,
            "only Home: nothing is created when a folder is refused"
        );
        new(&envs, "Twin", None, &[]).unwrap();
        new(&envs, "twin", None, &[]).unwrap();
        assert!(matches!(
            envs.find("TWIN"),
            Err(EnvironmentError::Invalid(_))
        ));
    }

    #[test]
    fn a_bare_folder_maps_to_one_environment() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let first = envs.for_folder(&path(&project)).unwrap();
        let again = envs.for_folder(&path(&project)).unwrap();
        assert_eq!(first.id, again.id);
        assert_eq!(envs.list().len(), 2, "Home and the folder's environment");
        assert_eq!(
            first.name,
            project.path().file_name().unwrap().to_string_lossy()
        );
    }

    #[test]
    fn an_unreadable_file_is_set_aside() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("environments.json"), "not json").unwrap();
        let envs = store(data.path());
        let listed = envs.list();
        assert!(listed.len() == 1 && listed[0].builtin, "only Home is left");
        assert!(data.path().join("environments.json.unreadable").exists());
        // Changes are refused, and nothing is written in the file's place.
        assert!(matches!(
            new(&envs, "Work", None, &[]),
            Err(EnvironmentError::ReadOnly(_))
        ));
        assert!(matches!(
            envs.delete("anything"),
            Err(EnvironmentError::ReadOnly(_))
        ));
        assert!(!data.path().join("environments.json").exists());
        let message = new(&envs, "Work", None, &[]).unwrap_err().to_string();
        assert!(message.contains("could not be read"), "{message}");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_set_aside_not_replaced_by_home_alone() {
        let data = tempfile::tempdir().unwrap();
        // A folder where the file should be: reading it fails with something other than NotFound.
        let in_the_way = data.path().join("environments.json");
        std::fs::create_dir_all(&in_the_way).unwrap();
        std::fs::write(in_the_way.join("precious.txt"), "kept").unwrap();
        let envs = store(data.path());
        assert_eq!(envs.list().len(), 1, "Home, in memory");
        let aside = data.path().join("environments.json.unreadable");
        assert_eq!(
            std::fs::read_to_string(aside.join("precious.txt")).unwrap(),
            "kept",
            "what was there is kept"
        );
    }

    #[test]
    fn a_folder_given_to_home_still_gets_its_own_environment() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        envs.add_folder(HOME_ID, &path(&project)).unwrap();
        let made = envs.for_folder(&path(&project)).unwrap();
        assert!(!made.builtin && made.id != HOME_ID);
        assert_eq!(envs.list().len(), 2);
    }

    #[test]
    fn home_always_exists_once_first_and_with_a_name_safe_for_a_folder() {
        let data = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let listed = envs.list();
        assert_eq!(listed.len(), 1);
        let home = &listed[0];
        assert_eq!((home.id.as_str(), home.name.as_str()), (HOME_ID, "Home"));
        assert!(home.builtin && home.folders.is_empty() && !home.persistent_agent);
        assert!(home.agents.is_empty(), "no agents by default");
        assert!(crate::workspaces::safe_id(&home.id));
        // Restarts keep the one Home, with what the user changed about it.
        envs.update(EnvironmentUpdateParams {
            id: HOME_ID.into(),
            name: Some("My place".into()),
            ..EnvironmentUpdateParams::default()
        })
        .unwrap();
        let again = store(data.path());
        assert_eq!(again.list().len(), 1);
        assert_eq!(again.get(HOME_ID).unwrap().name, "My place");
    }

    #[test]
    fn a_store_from_before_home_gains_it_first_without_losing_anything() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let old = store(data.path());
        let work = new(&old, "Work", None, &[path(&folder)]).unwrap();
        // Written as an older version did: no Home, no `builtin` field.
        let mut file: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(data.path().join("environments.json")).unwrap(),
        )
        .unwrap();
        let kept: Vec<_> = file["environments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|env| env["id"] != HOME_ID)
            .cloned()
            .map(|mut env| {
                env.as_object_mut().unwrap().remove("builtin");
                env
            })
            .collect();
        file["environments"] = serde_json::Value::Array(kept);
        std::fs::write(data.path().join("environments.json"), file.to_string()).unwrap();

        let upgraded = store(data.path());
        let listed = upgraded.list();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, HOME_ID);
        assert_eq!(listed[1], work);
        assert_eq!(store(data.path()).list(), listed, "and it was saved");
    }

    #[test]
    fn home_cannot_be_deleted_or_moved_to_another_runtime() {
        let data = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        assert!(matches!(
            envs.delete(HOME_ID),
            Err(EnvironmentError::Invalid(_))
        ));
        assert!(envs.get(HOME_ID).is_some());
        let moved = envs.update(EnvironmentUpdateParams {
            id: HOME_ID.into(),
            runtime: Some(EnvironmentRuntime::Wsl {
                distro: "Ubuntu".into(),
            }),
            ..EnvironmentUpdateParams::default()
        });
        assert!(matches!(moved, Err(EnvironmentError::Invalid(_))));
        // Folders may be added by the user, who then opens that project to Home.
        let folder = tempfile::tempdir().unwrap();
        let with = envs.add_folder(HOME_ID, &path(&folder)).unwrap();
        assert_eq!(with.folders.len(), 1);
    }

    fn agent_env(envs: &Environments, folder: &tempfile::TempDir) -> EnvironmentInfo {
        new(envs, "Work", None, &[path(folder)]).unwrap()
    }

    #[test]
    fn agent_names_and_roles_are_checked() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let env = agent_env(&envs, &folder);
        // Length: 60 characters is the limit, counted as characters, not bytes.
        assert!(envs.add_agent(&env.id, &"é".repeat(60), None).is_ok());
        assert!(envs.add_agent(&env.id, &"é".repeat(61), None).is_err());
        assert!(envs.add_agent(&env.id, "  ", None).is_err());
        // One line of ordinary characters: no line breaks or other control characters.
        for name in [
            "Plan\nner",
            "Plan\rner",
            "Plan\u{7}ner",
            "Plan\u{1b}[2J",
            "Plan\u{2028}ner",
            "Plan\u{2029}ner",
            "Plan\u{202e}ner",
            "\u{202a}Planner",
            "Plan\u{2066}ner\u{2069}",
        ] {
            let error = envs.add_agent(&env.id, name, None).unwrap_err().to_string();
            assert!(error.contains("control characters"), "{name:?}: {error}");
        }
        // A role may have lines, but not other control characters, and is at most 4000.
        assert!(
            envs.add_agent(&env.id, "A", Some("line one\nline two"))
                .is_ok()
        );
        assert!(
            envs.add_agent(&env.id, "B", Some(&"x".repeat(4000)))
                .is_ok()
        );
        assert!(
            envs.add_agent(&env.id, "C", Some(&"x".repeat(4001)))
                .is_err()
        );
        assert!(envs.add_agent(&env.id, "D", Some("bad\u{0}role")).is_err());
    }

    #[test]
    fn agent_names_are_unique_with_unicode_case_folding_and_across_updates() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let env = agent_env(&envs, &folder);
        let planner = envs.add_agent(&env.id, "Éditeur", None).unwrap();
        let other = envs.add_agent(&env.id, "Reviewer", None).unwrap();
        // É and é are one name; so are padded spellings.
        let error = envs.add_agent(&env.id, " éditeur ", None).unwrap_err();
        assert!(error.to_string().contains("already has an agent"));
        // A rename onto another agent's name is refused; onto its own name (any case) is not.
        let error = envs
            .update_agent(&env.id, &other.id, Some("ÉDITEUR"), None)
            .unwrap_err();
        assert!(error.to_string().contains("already has an agent"));
        assert!(
            envs.update_agent(&env.id, &planner.id, Some("éDITEUR"), None)
                .is_ok()
        );
    }

    #[test]
    fn an_agent_of_another_environment_is_not_found() {
        let data = tempfile::tempdir().unwrap();
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let envs = store(data.path());
        let first = agent_env(&envs, &one);
        let second = new(&envs, "Play", None, &[path(&two)]).unwrap();
        let agent = envs.add_agent(&first.id, "Planner", None).unwrap();
        assert!(matches!(
            envs.update_agent(&second.id, &agent.id, Some("X"), None),
            Err(EnvironmentError::NotFound(_))
        ));
        assert!(matches!(
            envs.remove_agent(&second.id, &agent.id),
            Err(EnvironmentError::NotFound(_))
        ));
        assert!(matches!(
            envs.set_agent_session(&second.id, &agent.id, Some("s".into())),
            Err(EnvironmentError::NotFound(_))
        ));
        assert_eq!(envs.get(&first.id).unwrap().agents.len(), 1);
    }

    fn switch(
        envs: &Environments,
        id: &str,
        on: bool,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        envs.update(EnvironmentUpdateParams {
            id: id.into(),
            persistent_agent: Some(on),
            ..EnvironmentUpdateParams::default()
        })
    }

    #[test]
    fn the_deprecated_switch_adds_one_agent_and_removes_only_the_default() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        // Created through the alias: one default agent, and "on" again changes nothing.
        let env = envs
            .create(EnvironmentCreateParams {
                name: "Work".into(),
                folders: vec![path(&folder)],
                persistent_agent: Some(true),
                ..EnvironmentCreateParams::default()
            })
            .unwrap();
        assert_eq!(env.agents.len(), 1);
        assert_eq!(env.agents[0].name, DEFAULT_AGENT_NAME);
        let id = env.agents[0].id.clone();
        assert_eq!(switch(&envs, &env.id, true).unwrap().agents[0].id, id);
        envs.add_agent(&env.id, "Planner", None).unwrap();
        assert_eq!(switch(&envs, &env.id, true).unwrap().agents.len(), 2);
        // Off with two agents is refused and removes nothing.
        let error = switch(&envs, &env.id, false).unwrap_err().to_string();
        assert!(error.contains("agent_delete"), "{error}");
        assert_eq!(envs.get(&env.id).unwrap().agents.len(), 2);
        // Off with one agent that has a role, or a name of its own, is refused too.
        envs.remove_agent(&env.id, &id).unwrap();
        envs.update_agent(
            &env.id,
            &envs.get(&env.id).unwrap().agents[0].id,
            None,
            Some("Plans"),
        )
        .unwrap();
        assert!(switch(&envs, &env.id, false).is_err());
        let keep = envs.get(&env.id).unwrap().agents[0].id.clone();
        envs.update_agent(&env.id, &keep, None, Some("")).unwrap();
        assert!(
            switch(&envs, &env.id, false)
                .unwrap_err()
                .to_string()
                .contains("not the default")
        );
        // The plain default agent goes, and its session stays linked for the next "on".
        envs.remove_agent(&env.id, &keep).unwrap();
        switch(&envs, &env.id, true).unwrap();
        let default = envs.get(&env.id).unwrap().agents[0].id.clone();
        envs.set_agent_session(&env.id, &default, Some("old-session".into()))
            .unwrap();
        let off = switch(&envs, &env.id, false).unwrap();
        assert!(off.agents.is_empty() && !off.persistent_agent);
        assert_eq!(off.agent_session_id.as_deref(), Some("old-session"));
        let on = switch(&envs, &env.id, true).unwrap();
        assert_eq!(on.agents[0].session_id.as_deref(), Some("old-session"));
    }

    fn legacy_file(dir: &Path, persistent: bool, session: Option<&str>) {
        let folder = dir.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        let env = serde_json::json!({
            "id": "e1", "name": "Old", "folders": [folder], "persistent_agent": persistent,
            "agent_session_id": session,
        });
        std::fs::write(
            dir.join("environments.json"),
            serde_json::json!({ "environments": [env] }).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn a_legacy_persistent_session_migrates_once_and_a_second_load_changes_nothing() {
        let data = tempfile::tempdir().unwrap();
        legacy_file(data.path(), true, Some("sess-1"));
        let first = store(data.path()).list();
        assert_eq!(first[1].agents.len(), 1);
        assert_eq!(first[1].agents[0].session_id.as_deref(), Some("sess-1"));
        let saved = std::fs::read_to_string(data.path().join("environments.json")).unwrap();
        // Loading again finds the agent already there: same id, file untouched.
        let second = store(data.path()).list();
        assert_eq!(second[1].agents, first[1].agents);
        assert_eq!(
            std::fs::read_to_string(data.path().join("environments.json")).unwrap(),
            saved
        );
    }

    #[test]
    fn a_failed_save_during_migration_keeps_the_session_link() {
        let data = tempfile::tempdir().unwrap();
        legacy_file(data.path(), true, Some("sess-1"));
        // The temporary file cannot be written (a folder is in its place): the save fails.
        std::fs::create_dir(data.path().join("environments.json.tmp")).unwrap();
        let envs = store(data.path());
        let agents = envs.list()[1].agents.clone();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].session_id.as_deref(), Some("sess-1"));
        // The file still has the old form, so the next load migrates the same session.
        std::fs::remove_dir(data.path().join("environments.json.tmp")).unwrap();
        let again = store(data.path()).list();
        assert_eq!(again[1].agents[0].session_id.as_deref(), Some("sess-1"));
    }

    #[test]
    fn a_migrated_agent_is_reported_until_it_has_started_once() {
        let data = tempfile::tempdir().unwrap();
        legacy_file(data.path(), true, Some("sess-1"));
        let envs = store(data.path());
        let agent = envs.list().remove(1).agents.remove(0);
        // A restart before the first start (or a first start that failed) loses nothing.
        let restarted = store(data.path());
        assert!(restarted.take_migrated(&agent.id));
        assert!(!restarted.take_migrated(&agent.id), "only the first start");
        // Once it has started, a later load has nothing to retitle.
        assert!(!store(data.path()).take_migrated(&agent.id));
    }

    #[test]
    fn names_refuse_separators_marks_and_controls_anywhere_including_the_edges() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let envs = store(data.path());
        let env = new(&envs, "Work", None, &[path(&folder)]).unwrap();
        for bad in [
            "\u{2028}Planner",
            "Planner\u{2029}",
            "\u{200E}Planner",
            "Plan\u{200F}ner",
            "Planner\u{061C}",
            "\nPlanner",
            "Planner\t",
        ] {
            assert!(envs.add_agent(&env.id, bad, None).is_err(), "{bad:?}");
            assert!(new(&envs, bad, None, &[]).is_err(), "environment {bad:?}");
        }
        // Spaces at the edges are only trimmed.
        assert_eq!(
            envs.add_agent(&env.id, "  Planner  ", None).unwrap().name,
            "Planner"
        );
        assert_eq!(new(&envs, "  Home 2  ", None, &[]).unwrap().name, "Home 2");
    }

    #[test]
    fn an_environment_named_before_a_character_was_forbidden_can_still_be_edited() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let file = data.path().join("environments.json");
        let env = new(&store(data.path()), "Zzyzx", None, &[path(&folder)]).unwrap();
        // The stored name now holds a line separator, as an older version allowed.
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("Zzyzx", "Zz\\u2028yzx")).unwrap();
        let envs = store(data.path());
        let stored = envs.find(&env.id).unwrap().name;
        assert_eq!(stored, "Zz\u{2028}yzx");

        // Saving it with its name unchanged goes through.
        let saved = envs
            .update(EnvironmentUpdateParams {
                id: env.id.clone(),
                name: Some(stored.clone()),
                color: Some("blue".into()),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
        assert_eq!(saved.name, stored);
        assert_eq!(saved.color.as_deref(), Some("blue"));
        // A name that changes is checked.
        let renamed = |name: &str| {
            envs.update(EnvironmentUpdateParams {
                id: env.id.clone(),
                name: Some(name.into()),
                ..EnvironmentUpdateParams::default()
            })
        };
        assert!(renamed("Other\u{2029}").is_err());
        assert_eq!(renamed("Other").unwrap().name, "Other");
    }

    #[test]
    fn the_read_only_message_says_what_happened_to_the_file() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("environments.json"), "not json").unwrap();
        let envs = store(data.path());
        let said = new(&envs, "Work", None, &[]).unwrap_err().to_string();
        assert!(said.contains("was set aside"), "{said}");

        // Where the file cannot be moved aside (a folder with something in it is in the way).
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("environments.json"), "not json").unwrap();
        let aside = data.path().join("environments.json.unreadable");
        std::fs::create_dir_all(&aside).unwrap();
        std::fs::write(aside.join("keep"), "x").unwrap();
        let envs = store(data.path());
        let said = new(&envs, "Work", None, &[]).unwrap_err().to_string();
        assert!(said.contains("could not be set aside"), "{said}");
        assert!(!said.contains("was set aside"), "{said}");
        assert!(
            data.path().join("environments.json").is_file(),
            "left where it was"
        );
    }

    #[test]
    fn a_legacy_turned_off_agent_keeps_its_session_link_without_an_agent() {
        let data = tempfile::tempdir().unwrap();
        legacy_file(data.path(), false, Some("sess-old"));
        let env = store(data.path()).list().remove(1);
        assert!(env.agents.is_empty() && !env.persistent_agent);
        assert_eq!(env.agent_session_id.as_deref(), Some("sess-old"));
        // Turning the deprecated switch on continues that session.
        let envs = store(data.path());
        let on = switch(&envs, "e1", true).unwrap();
        assert_eq!(on.agents[0].session_id.as_deref(), Some("sess-old"));
    }
}
