//! `environments.create_worktree`: a worktree of a repository an environment already holds, in
//! the folder the daemon derives from the user's settings, owned by that environment.

use super::*;
use crate::worktrees as trees;
use serde::{Deserialize, Serialize};

/// The parameters. No path: the daemon derives it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateWorktreeParams {
    /// The environment. Left out: the session's, else the only one holding the repository.
    #[serde(default)]
    pub(crate) id: Option<String>,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    pub(crate) repository: String,
    pub(crate) branch: String,
    /// What a new branch starts from.
    #[serde(default)]
    pub(crate) base: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CreateWorktreeResult {
    pub(crate) environment_id: String,
    pub(crate) repository: String,
    pub(crate) branch: String,
    pub(crate) path: String,
    /// Whether the branch was created (false: an existing one was checked out).
    pub(crate) new_branch: bool,
}

/// Whether the folder `environment` holds the repository at `repo`: it is that folder, or one
/// around it. A folder deeper inside the repository does not hold it.
fn holds(environment: &[String], repo: &Path) -> bool {
    let repo = trees::normalised(repo);
    environment
        .iter()
        .any(|folder| trees::within(&repo, &trees::normalised(Path::new(folder))))
}

impl DaemonState {
    /// Makes the worktree and adds it to the environment as a folder it owns.
    pub(crate) fn create_agent_worktree(
        self: &Arc<Self>,
        params: &CreateWorktreeParams,
    ) -> Result<CreateWorktreeResult, String> {
        let given = Path::new(params.repository.trim());
        let repo = given
            .is_absolute()
            .then(|| trees::repository(given))
            .flatten()
            .ok_or("repository must be the absolute path of a git repository on this machine")?;
        let of_session = match &params.session_id {
            Some(session) => Some(
                self.session(session)
                    .and_then(|_| {
                        self.placements
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .get(session)
                            .and_then(|placement| placement.environment_id.clone())
                    })
                    .ok_or_else(|| format!("session {session} works in no environment"))?,
            ),
            None => None,
        };
        if let (Some(id), Some(of_session)) = (&params.id, &of_session)
            && id != of_session
        {
            return Err("that session works in another environment".into());
        }
        let env = match params.id.clone().or(of_session) {
            Some(id) => self
                .environments
                .get(&id)
                .ok_or_else(|| format!("no environment has the id {id}"))?,
            None => {
                let mut holding = self
                    .environments
                    .list()
                    .into_iter()
                    .filter(|env| !env.runtime.is_remote() && holds(&env.folders, &repo));
                match (holding.next(), holding.next()) {
                    (Some(env), None) => env,
                    (None, _) => return Err("no environment holds that repository".into()),
                    _ => {
                        return Err(
                            "more than one environment holds that repository; name one".into()
                        );
                    }
                }
            }
        };
        if env.runtime.is_remote() {
            return Err("worktrees are made only for folders on this machine".into());
        }
        if !holds(&env.folders, &repo) {
            return Err(format!("{} does not hold that repository", env.name));
        }
        if self.worktrees_off() {
            return Err("worktrees.mode is off".into());
        }
        if env.worktree_dir.as_deref().is_none_or(str::is_empty) && !self.worktree_place_chosen() {
            return Err(
                "no worktree folder is set: set worktrees.location in your settings, or the \
                 environment's worktree folder"
                    .into(),
            );
        }

        let mut layout = self.worktree_layout_for(Some(&env.id), "agent");
        layout.session = params.session_id.clone().unwrap_or_else(|| "agent".into());
        let branch = params.branch.trim();
        let repo_shown = repo.display().to_string();
        let base_branch = trees::git(&repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok()
            .filter(|name| !name.is_empty());
        let added = trees::add_for_branch(
            &repo,
            branch,
            params.base.as_deref().map(str::trim),
            &layout,
            |path| match crate::environment_access::worktree_refusal(
                self,
                &env,
                &path.display().to_string(),
            ) {
                Some(why) => Err(why),
                None => Ok(()),
            },
        )?;
        let guard =
            |_: &str, stored: &str| crate::environment_access::worktree_refusal(self, &env, stored);
        if let Err(error) = self
            .environments
            .add_folder_stored(&env.id, &added.path, Some(&guard))
        {
            // Only this call's own, unchanged worktree is taken back.
            if let Err(left) = trees::remove_one(&repo, Path::new(&added.path), false) {
                tracing::warn!(path = %added.path, %left, "a worktree could not be taken back");
            }
            return Err(error.to_string());
        }
        self.record_owned(OwnedRecord {
            environment_id: env.id.clone(),
            path: added.path.clone(),
            temp_folder: false,
            repo: repo_shown.clone(),
            // A branch that was already there is the user's: deleting the environment keeps it.
            branch: if added.new_branch {
                branch.to_string()
            } else {
                String::new()
            },
            base_branch,
            base: added.base,
        });
        self.sync_environment_agent(&env.id);
        self.announce_environments();
        tracing::info!(environment = %env.id, path = %added.path, "a worktree was added to an environment");
        Ok(CreateWorktreeResult {
            environment_id: env.id,
            repository: repo_shown,
            branch: branch.to_string(),
            path: added.path,
            new_branch: added.new_branch,
        })
    }

    /// Whether the user's own layers say where worktrees go (the default alone does not).
    fn worktree_place_chosen(&self) -> bool {
        imperium_config::load(&self.paths, None, std::env::vars()).is_ok_and(|config| {
            ["worktrees.location", "sessions.worktree_dir"]
                .iter()
                .any(|key| {
                    config.explain(key).is_some_and(|found| {
                        found
                            .source
                            .is_some_and(|source| *source != imperium_config::Source::Default)
                            && found.value.as_str().is_some_and(|value| !value.is_empty())
                    })
                })
        })
    }
}
