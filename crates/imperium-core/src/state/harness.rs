//! A session's Ratio harness (RatioHost stage 4): selecting one (`session.create`'s `harness`,
//! `session.control` `set_harness`, `harness.select`), pinning it, and the read-only
//! `harnesses.*` methods. A selection is compiled once and that program runs until the user
//! selects again, whatever happens to the files meanwhile.

use imperium_engine::ratio::{
    Harness, HarnessTape, HarnessWatch, MainSystemText, MemoryJournal, Program, ROOT_MODEL,
    StoreJournal,
};
use imperium_protocol::methods::{
    EnvironmentSessionDefaults, HarnessConstant, HarnessInfo, HarnessPackage, HarnessProfile,
    HarnessPromptPreview, HarnessesListResult,
};

use std::collections::BTreeMap;

use super::create::EarlyHarness;
use super::*;
use crate::harnesses::{Choice, Selection};
use crate::ratio_tapes::{TapeKeeper, Tapes};

mod read;

/// The meta key a session's selection is recorded under.
const META_KEY: &str = "harness";

/// The notice for a session whose Ratio state is kept in memory because the secret store is
/// unavailable.
pub(crate) const MEMORY_ONLY_NOTICE: &str = "This session's Ratio state is kept in memory only \
    (no secret store is available), so it cannot be resumed after Imperium restarts.";

/// The notice for a session whose tapes use a key of their own because the secret store is
/// unavailable.
pub(crate) const TAPE_KEY_NOTICE: &str = "This session's Ratio tapes use a key kept in memory only \
    (no secret store is available), so they can be replayed only in this session.";

/// The notice for a session whose Ratio state is kept in memory because the secret store takes no
/// new entry.
pub(crate) const STORE_FULL_NOTICE: &str = "This session's Ratio state is kept in memory only: \
    the system's credential store is full, so the state cannot be resumed after Imperium restarts. \
    Remove credentials you no longer need from it (on Windows: Control Panel, Credential Manager), \
    then restart Imperium.";

/// The notice for a session whose Ratio state is kept in memory because the secret store in use is
/// not the one the data folder's saved state was sealed with.
pub(crate) const KEY_MISSING_NOTICE: &str = "This session's Ratio state is kept in memory only: \
    the key of the state saved earlier is not in the secret store Imperium uses now (the system's \
    keychain may be locked). The saved state is unchanged; unlock the keychain and restart Imperium \
    to use it again.";

/// Adds `notice` to `notices`, unless the session's journal says it already: a session is told
/// once, not after every restart.
fn push_once(notices: &mut Vec<String>, notice: &str, journal: Option<&Path>) {
    let said = journal.is_some_and(|journal| {
        imperium_engine::journal_events(journal)
            .iter()
            .any(|event| {
                matches!(
                    &event.event,
                    imperium_protocol::session::SessionEvent::Notice { message } if message == notice
                )
            })
    });
    if !said {
        notices.push(notice.to_owned());
    }
}

/// The meta key of the profile a session started with, kept apart from [`META_KEY`] so a later
/// `set_harness` cannot remove its narrowing.
pub(crate) const ROOT_PROFILE_KEY: &str = "root_profile";

/// What a session's root took from the profile it started with: its tools and instructions,
/// recorded so a resumed session keeps them whatever harness it runs then, and whether or not
/// the profile still selects (a narrowing never fails open).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct RootProfile {
    pub name: String,
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub no_tools: bool,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub origin: String,
}

impl RootProfile {
    pub(crate) fn of(agent: &imperium_extensions::AgentDef) -> RootProfile {
        RootProfile {
            name: agent.name.clone(),
            tools: agent.tools.clone(),
            no_tools: agent.no_tools,
            prompt: agent.prompt.clone(),
            origin: agent.origin.clone(),
        }
    }

    /// Whether the profile narrows the root's tools or gives it instructions.
    pub(crate) fn applies(&self) -> bool {
        self.tools.is_some() || self.no_tools || !self.prompt.trim().is_empty()
    }

    /// The profile as the root agent it makes, when it [`applies`](Self::applies).
    pub(crate) fn agent(&self) -> Option<imperium_extensions::AgentDef> {
        self.applies().then(|| imperium_extensions::AgentDef {
            name: self.name.clone(),
            description: String::new(),
            tools: self.tools.clone(),
            no_tools: self.no_tools,
            skills: Vec::new(),
            namespace: None,
            model: None,
            tier: None,
            prompt: self.prompt.clone(),
            harness: None,
            harness_settings: BTreeMap::new(),
            machine: None,
            origin: self.origin.clone(),
            path: std::path::PathBuf::new(),
        })
    }

    /// What a session's meta recorded as its start profile. `Err`: a record that does not
    /// read (the resume is refused rather than run unnarrowed).
    pub(crate) fn recorded(
        meta: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Option<RootProfile>, String> {
        match meta.get(ROOT_PROFILE_KEY) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => serde_json::from_value(value.clone())
                .map(Some)
                .map_err(|e| format!("the session's recorded start profile does not read: {e}")),
        }
    }
}

/// Whether `chosen` can use no tool that the profile `own` keeps from a session's root.
fn keeps_tool_limit(
    own: &imperium_extensions::AgentDef,
    chosen: Option<&imperium_extensions::AgentDef>,
) -> bool {
    if own.tools.is_none() && !own.no_tools {
        return true;
    }
    let Some(chosen) = chosen else {
        return false;
    };
    chosen.no_tools
        || !own.no_tools
            && chosen.tools.as_ref().is_some_and(|tools| {
                let mine = own.tools.as_deref().unwrap_or_default();
                tools.iter().all(|tool| mine.contains(tool))
            })
}

/// What a selection's pinned package is, as clients see it.
pub(crate) fn info(selection: &Selection) -> HarnessInfo {
    HarnessInfo {
        profile: selection.profile.clone(),
        ..package_info(&selection.resolved)
    }
}

/// What a compiled package is, as clients see it.
fn package_info(resolved: &crate::harnesses::Resolved) -> HarnessInfo {
    let program = &resolved.program;
    HarnessInfo {
        name: program.name.clone(),
        version: program.version.clone(),
        hash: Some(program.hash.clone()),
        closure_hash: Some(program.closure_hash.clone()),
        source: Some(resolved.source.clone()),
        profile: None,
    }
}

/// The harness code mode runs when `harness.select` names none.
pub(crate) const DEFAULT_WORK_HARNESS: &str = "std:default";

impl DaemonState {
    /// The harness code mode runs: the user's own `harness.select` when it names a Ratio
    /// harness, else [`DEFAULT_WORK_HARNESS`].
    pub(crate) fn code_harness_spec(&self) -> String {
        self.selected_harness_spec()
            .unwrap_or_else(|| DEFAULT_WORK_HARNESS.to_owned())
    }

    /// The user's own `harness.select`, when it names anything but the native loop.
    fn selected_harness_spec(&self) -> Option<String> {
        self.settings()
            .harness
            .select
            .as_deref()
            .map(str::trim)
            .filter(|spec| !spec.is_empty() && *spec != "native")
            .map(str::to_owned)
    }

    /// The agent profile the user's `harness.select` names, whether or not its harness can run:
    /// its tools and instructions hold in every mode.
    pub(super) fn selected_profile(&self) -> Option<imperium_extensions::AgentDef> {
        let spec = self.selected_harness_spec()?;
        crate::harnesses::named_profile(&spec, &self.harness_profiles()).cloned()
    }

    /// The environment's own record of how sessions start there, for a new session a person
    /// starts. Empty for every other start (resumed, background, persistent, launched,
    /// evaluation), which keeps what it did before or what it recorded.
    pub(super) fn environment_start(
        &self,
        options: &SessionOptions,
        environment_id: Option<&str>,
    ) -> EnvironmentSessionDefaults {
        if options.eval.is_some()
            || options.resume_id.is_some()
            || options.background
            || options.persistent
            || options.launcher.is_some()
        {
            return EnvironmentSessionDefaults::default();
        }
        environment_id
            .and_then(|id| self.environments.get(id))
            .and_then(|env| env.sessions)
            .unwrap_or_default()
    }

    /// Refuses a profile an environment cannot be saved with: one that does not resolve.
    /// `ratio.enabled` is not asked here; a start with it off falls back to chat with a notice.
    pub(crate) fn check_environment_profile(
        &self,
        spec: &str,
        environment_id: Option<&str>,
        project: Option<&Path>,
    ) -> Result<(), String> {
        let spec = spec.trim();
        if spec.is_empty() || spec == "native" {
            return Ok(());
        }
        let mut settings = self.environment_settings(environment_id).settings;
        settings.ratio.enabled = true;
        self.select_harness(spec, &settings, project, environment_id)
            .map(drop)
    }

    /// The harness code mode runs when the user picks code in an environment: its profile,
    /// unless it has none or one that runs the native loop, which give
    /// [`Self::code_harness_spec`]. A profile that does not resolve is kept, so that the start
    /// is refused rather than run with another.
    pub(super) fn environment_code_spec(
        &self,
        profile: Option<&str>,
        settings: &imperium_config::Settings,
        project: Option<&Path>,
        environment_id: Option<&str>,
    ) -> String {
        profile
            .filter(|spec| {
                !matches!(
                    self.select_harness(spec, settings, project, environment_id),
                    Ok(Choice::Native { .. })
                )
            })
            .map_or_else(|| self.code_harness_spec(), str::to_owned)
    }

    /// What a new session in chat mode takes from the user's `harness.select`: the native loop
    /// with the selected profile's model, tools and instructions, so the mode never drops what
    /// the profile narrows. `None`: nothing is selected, or a package, which carries none.
    ///
    /// `environment_profile` is the environment's own, which takes the place of
    /// `harness.select` (`native`: no profile at all).
    ///
    /// `instead_of_code`: the environment's default is code and it cannot run, so the refusal of
    /// the selection is told. A bare name that resolves to nothing is told in any case, since it
    /// may name a profile that is gone and whose limits are unknown.
    pub(super) fn chat_harness(
        &self,
        settings: &imperium_config::Settings,
        project: Option<&Path>,
        environment_id: Option<&str>,
        instead_of_code: bool,
        environment_profile: Option<&str>,
    ) -> Option<EarlyHarness> {
        let spec = match environment_profile {
            Some(spec) => (spec != "native").then(|| spec.to_owned())?,
            None => self.selected_harness_spec()?,
        };
        let refusal = || {
            self.select_harness(&spec, settings, project, environment_id)
                .err()
        };
        let Some(profile) =
            crate::harnesses::named_profile(&spec, &self.harness_profiles()).cloned()
        else {
            // A profile the environment names that is gone is told, as a bare name is.
            if !instead_of_code
                && environment_profile.is_none()
                && !crate::harnesses::is_bare(&spec)
            {
                return None;
            }
            let choice = Err(refusal()?);
            return Some(EarlyHarness::new(spec, choice));
        };
        let native = matches!(profile.harness.as_deref(), None | Some("native"));
        let notice = instead_of_code.then(refusal).flatten().map(|error| {
            format!(
                "{error}; this session runs the native loop with the tools and instructions of \
                 the profile {}",
                profile.name
            )
        });
        let choice = Choice::Native {
            // The loop is the profile's own choice only when it names the native one.
            profile: native.then(|| profile.name.clone()),
            agent: Some(Box::new(profile)),
        };
        // A Ratio-backed profile is recorded as `native`, so a resume stays in chat; what the
        // profile narrows is recorded apart ([`ROOT_PROFILE_KEY`]).
        let recorded = if native { spec } else { "native".to_owned() };
        Some(EarlyHarness {
            notice,
            ..EarlyHarness::new(recorded, Ok(choice))
        })
    }

    /// What a new session says when chat is its environment's default while `harness.select`
    /// names a Ratio harness, which such a session ran before session modes. `None` when nothing
    /// is replaced: no selection, one that is the native loop, or one that cannot run now
    /// (`/mode code` would not start it).
    pub(super) fn chat_default_notice(
        &self,
        settings: &imperium_config::Settings,
        project: Option<&Path>,
        environment_id: Option<&str>,
    ) -> Option<String> {
        let spec = self.selected_harness_spec()?;
        let choice = self
            .select_harness(&spec, settings, project, environment_id)
            .ok()?;
        matches!(choice, Choice::Ratio(_)).then(|| {
            format!(
                "This session starts in chat, not in the profile harness.select names ({spec}). \
                 The mode control under the conversation (/mode code in imperium chat) starts that \
                 profile."
            )
        })
    }

    /// The mode a new session starts in when nothing names one (D-mode, decided by the owner):
    /// chat in the Home environment; in a custom environment, code. No environment (a headless
    /// `imperium run` names none) counts as Home: chat. Code needs Ratio, so while
    /// `ratio.enabled` is off (in the user's configuration or the environment's) the default
    /// stays chat: a proposal beyond the decision, for root to confirm.
    pub(crate) fn default_mode(
        environment_id: Option<&str>,
        ratio_enabled: bool,
    ) -> imperium_protocol::methods::SessionMode {
        use imperium_protocol::methods::SessionMode;
        let custom = environment_id.is_some_and(|id| id != crate::environments::HOME_ID);
        if !custom || !ratio_enabled {
            SessionMode::Chat
        } else {
            SessionMode::Code
        }
    }

    /// `session.control` `set_mode`: chat selects `native`, code the code harness
    /// ([`Self::code_harness_spec`]). A session already in the mode keeps its harness.
    ///
    /// # Errors
    ///
    /// As [`Self::set_harness`]; code mode with `ratio.enabled` off names that.
    pub(crate) async fn set_mode(
        &self,
        session: &Session,
        mode: imperium_protocol::methods::SessionMode,
    ) -> Result<(HarnessInfo, HarnessInfo, Vec<String>), (i32, String)> {
        use imperium_protocol::methods::SessionMode;
        let current = self
            .session_harness_info(session.id())
            .unwrap_or_else(HarnessInfo::native);
        if current.mode() == mode {
            return Ok((current.clone(), current, Vec::new()));
        }
        let spec = match mode {
            SessionMode::Chat => "native".to_owned(),
            SessionMode::Code => self.code_harness_spec(),
        };
        self.set_harness(session, &spec)
            .await
            .map_err(|(code, message)| (code, format!("{} mode: {message}", mode.as_str())))
    }

    /// The harness profiles a bare name can be: the user's own, then the built-in ones.
    /// Plugins' and projects' profiles are not offered as a session's harness yet.
    pub(crate) fn harness_profiles(&self) -> Vec<imperium_extensions::AgentDef> {
        let (profiles, notices) = crate::harnesses::profiles(self.paths.config_dir(), &[]);
        for notice in notices {
            tracing::warn!("{notice}");
        }
        profiles
    }

    /// The plugins' and the project's packages a selection may reach: the plugins the load-time
    /// gate lets through (enabled by the user, and approved when they carry code or harnesses,
    /// pinned by content hash) and the plugin folders of the user's own `extensions.plugin_dirs`
    /// (which skip the gate, as their hooks do); and `project`'s `.imperium/harnesses/` only when
    /// it is in `ratio.trusted_projects` of the user's own configuration (an environment's file
    /// cannot set it).
    ///
    /// A plugin counts only while it is switched on for the session: the user's list, the
    /// environment's lists and a trusted repository's (merged into `settings`) all apply, as they
    /// do when the session loads its plugins.
    pub(crate) fn harness_sources(
        &self,
        project: Option<&Path>,
        settings: &imperium_config::Settings,
        environment_id: Option<&str>,
    ) -> crate::harnesses::Sources {
        let user = self.settings();
        let repo_disabled = self
            .environment_settings(environment_id)
            .repo_disabled_plugins;
        let (user_list, repository, environment) = self.plugin_lists(
            &settings.extensions.disabled_plugins,
            &repo_disabled,
            environment_id,
        );
        let gate =
            crate::plugin_records::gate(&self.paths, crate::plugin_records::production_verifier());
        let folders = gate
            .allowed
            .into_iter()
            .chain(imperium_extensions::plugins::plugin_folders(
                &user.extensions.plugin_dirs,
            ));
        let plugins = folders.filter_map(|folder| {
            let plugin = crate::plugin_records::parse(&folder)?;
            plugin_switch(&plugin.name, &user_list, &repository, &environment)
                .on
                .then(|| (plugin.name.clone(), folder))
        });
        let mut sources = crate::harnesses::Sources::none().with_plugins(plugins);
        if let Some(project) = project {
            sources = sources.with_project(project, &user.ratio.trusted_projects);
        }
        if settings.workflow.enabled {
            let inputs = self.pack_inputs(&settings.workflow);
            let dir = project.unwrap_or_else(|| self.paths.config_dir());
            if let Some(index) = imperium_policy::packs::resolve(&inputs, dir).index {
                sources = sources.with_packs(
                    index
                        .packs()
                        .iter()
                        .map(crate::harnesses::pack::PackSource::from),
                    crate::harnesses::pack::approvals(self.paths.data_dir()),
                );
            }
        }
        sources
    }

    /// Whether a paired phone or another computer may start a session with `spec`: the package
    /// it resolves to, as `settings` and `project` select it, is one `profile.remote` accepts
    /// and `spec` does not take away a tool limit of the user's `harness.select`. Returns that
    /// package's qualified name. A file path is refused unread, and a profile that runs the
    /// native loop is not a package.
    ///
    /// # Errors
    ///
    /// Why not, in words safe to answer another device with: no path and no diagnostics.
    pub(crate) fn remote_profile(
        &self,
        spec: &str,
        settings: &imperium_config::Settings,
        project: Option<&Path>,
        environment_id: Option<&str>,
    ) -> Result<String, String> {
        let spec = spec.trim();
        let own_settings = self.settings();
        let accepted = &own_settings.profile.remote;
        let not_accepted = || {
            format!(
                "the profile {spec} is not accepted from other devices: `profile.remote` on the \
                 computer that runs sessions does not list it"
            )
        };
        if spec.ends_with(".ratio") {
            return Err(not_accepted());
        }
        if !settings.ratio.enabled {
            return Err(format!(
                "the profile {spec} cannot run: `ratio.enabled` is off on this computer"
            ));
        }
        let cannot_run = || {
            format!(
                "the profile {spec} cannot run on this computer: it is unknown, does not \
                 compile or has no `@turn` entry (`profile.remote` names what it accepts)"
            )
        };
        let choice = self
            .select_harness(spec, settings, project, environment_id)
            .map_err(|why| {
                tracing::debug!(%why, "a profile another device named does not select");
                cannot_run()
            })?;
        let Choice::Ratio(selection) = &choice else {
            return Err(not_accepted());
        };
        if !crate::harnesses::accepted_remotely(&selection.resolved, accepted) {
            return Err(not_accepted());
        }
        // A session runs the `@turn` entry: a subagent-only package (Aedile) selects, but no
        // session of it could ever take a turn.
        if selection.resolved.program.turn_entry().is_none() {
            return Err(cannot_run());
        }
        if let Some(own) = self.selected_profile()
            && !keeps_tool_limit(&own, choice.agent())
        {
            return Err(format!(
                "the profile {spec} would lift the tool limit of this computer's own default \
                 profile ({}), so only the computer itself may choose it",
                own.name
            ));
        }
        Ok(selection.resolved.program.name.clone())
    }

    /// `harnesses.list` as a paired phone sees it: only what [`Self::remote_profile`] accepts,
    /// without paths, hashes, diagnostics or settings.
    pub(crate) fn harnesses_list_remote(&self) -> HarnessesListResult {
        let settings = self.settings();
        let accepted = |spec: &str| self.remote_profile(spec, &settings, None, None).ok();
        let full = self.harnesses_list();
        let packages = full
            .packages
            .into_iter()
            .filter(|p| p.active && p.has_turn && p.diagnostics.is_none())
            .filter(|p| accepted(&p.name).is_some())
            .map(|p| HarnessPackage {
                path: None,
                hash: None,
                closure_hash: None,
                diagnostics: None,
                offered: false,
                ..p
            })
            .collect();
        let profiles = full
            .profiles
            .into_iter()
            .filter_map(|p| {
                let package = accepted(&p.name)?;
                Some(HarnessProfile {
                    // The profile's own words may name a file.
                    harness: format!("ratio:{package}"),
                    settings: Vec::new(),
                    ..p
                })
            })
            .collect();
        let select = match accepted(&full.select) {
            Some(_) => full.select,
            None => "native".into(),
        };
        HarnessesListResult {
            packages,
            profiles,
            enabled: full.enabled,
            select,
        }
    }

    /// Resolves a selection against `settings` (the user's, narrowed by the environment's):
    /// `native` always; anything else only with `ratio.enabled`. `project` is the folder whose
    /// `.imperium/harnesses/` may load, when it is trusted.
    ///
    /// # Errors
    ///
    /// `ratio.enabled` off, or what [`crate::harnesses::select`] refuses.
    pub(crate) fn select_harness(
        &self,
        spec: &str,
        settings: &imperium_config::Settings,
        project: Option<&Path>,
        environment_id: Option<&str>,
    ) -> Result<Choice, String> {
        let mut choice = crate::harnesses::select(
            spec,
            &self.harness_profiles(),
            &self.settings().harness.settings,
            self.paths.config_dir(),
            &self.harness_sources(project, settings, environment_id),
            &self.settings().harness.offered,
        )?;
        if matches!(choice, Choice::Ratio(_)) && !settings.ratio.enabled {
            let why = if self.settings().ratio.enabled {
                "the environment's .imperium/config.toml turns `ratio.enabled` off"
            } else {
                "`ratio.enabled` is off: set `[ratio] enabled = true` in your own config.toml to \
                 run a Ratio harness"
            };
            return Err(format!("the harness {spec} was refused: {why}"));
        }
        if let Choice::Ratio(selection) = &mut choice {
            crate::eval::promote::apply(&self.paths, selection);
        }
        Ok(choice)
    }

    /// Keys for Ratio state that is kept in memory: fresh, with tapes under the user's tape key
    /// when the secret store holds it, else under a key of their own (the tape then replays
    /// only in this session), so an unavailable store never fails a start.
    /// Without the store a notice says so, unless `noted` (the caller already said it).
    fn ephemeral_ratio_keys(
        &self,
        notices: &mut Vec<String>,
        noted: bool,
    ) -> Result<imperium_engine::ratio::Keys, String> {
        let keys = imperium_engine::ratio::Keys::fresh()?.1;
        match self.ratio_state().tape_key() {
            Ok(user) => Ok(keys.with_user_tape(&user)),
            Err(error) if error.is_store_unavailable() => {
                tracing::warn!(%error, "the session's tape uses a key of its own");
                if !noted {
                    notices.push(TAPE_KEY_NOTICE.to_owned());
                }
                Ok(keys)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Where this daemon's sessions keep their Ratio state.
    pub(crate) fn ratio_state(&self) -> crate::ratio_state::RatioState {
        self.ratio.clone()
    }

    /// Moves what older versions kept of the sessions' Ratio state in the secret store, in the
    /// background. A session that opens meanwhile sees to its own.
    pub fn start_moving_ratio_entries(&self) {
        if let Err(error) = self.ratio.start_moving_legacy_entries() {
            tracing::warn!(%error, "could not start moving older Ratio entries out of the secret store");
        }
    }

    /// The engine's harness for an interactive session: its key and store journal in the data
    /// folder, sealed (`crate::ratio_state`), the root model under the
    /// names a package uses for it, no caps beyond the session's budgets.
    ///
    /// # Errors
    ///
    /// When the session's Ratio key cannot be read or made.
    ///
    /// With no secret store, or a full one, the state is kept in memory and one notice is added to
    /// `notices`, unless the session's journal has it already.
    pub(crate) fn session_harness(
        &self,
        notices: &mut Vec<String>,
        id: &str,
        journal: Option<&Path>,
        selection: &Selection,
        settings: &imperium_config::Settings,
        local: bool,
    ) -> Result<Harness, String> {
        let mut noted = false;
        let remembered = match journal {
            Some(_) => match self.ratio_state().session_keys(id) {
                Ok(keys) => Some((
                    keys,
                    Arc::new(self.ratio_state().journal(id)) as Arc<dyn StoreJournal>,
                )),
                // No usable secret store (no Secret Service on a headless Linux host, a full one): the
                // session keeps its Ratio state in memory, as an unremembered one does, and
                // cannot resume it after a restart. Any other failure still refuses the start.
                Err(error) if error.is_store_unavailable() => {
                    tracing::warn!(%error, session = id, "the session's Ratio state is kept in memory");
                    let notice = if error.is_store_full() {
                        STORE_FULL_NOTICE
                    } else if error.is_key_missing() {
                        KEY_MISSING_NOTICE
                    } else {
                        MEMORY_ONLY_NOTICE
                    };
                    push_once(notices, notice, journal);
                    noted = true;
                    None
                }
                Err(error) => return Err(error.into()),
            },
            // A session that is not remembered keeps its Ratio state in memory.
            None => None,
        };
        // Each turn's tape is kept beside the journal, for `harnesses.replay`: only where the key
        // its digests are taken under is kept too.
        let keeper = journal.filter(|_| remembered.is_some()).map(|journal| {
            let resolved = &selection.resolved;
            let file = resolved.path.as_ref().filter(|path| !path.is_dir());
            Arc::new(TapeKeeper {
                tapes: Tapes::of(journal),
                spec: file.map_or_else(
                    || resolved.program.name.clone(),
                    |path| path.to_string_lossy().into_owned(),
                ),
                hash: resolved.program.hash.clone(),
                closure_hash: resolved.program.closure_hash.clone(),
                resume: settings
                    .ratio
                    .resume
                    .then(|| crate::ratio_tapes::resume_file(journal)),
            }) as Arc<dyn HarnessWatch>
        });
        let (keys, store_journal): (_, Arc<dyn StoreJournal>) = match remembered {
            Some(pair) => pair,
            None => (
                self.ephemeral_ratio_keys(notices, noted)?,
                Arc::new(MemoryJournal::default()),
            ),
        };
        let mut aliases = BTreeMap::new();
        // The model the shipped packages name: the session's own.
        aliases.insert("princeps".to_owned(), None);
        aliases.insert(ROOT_MODEL.to_owned(), None);
        // `model.embed` with no model named: the embedding model memory search uses, only when
        // it can be called (`embedder` refuses a local or Imperium Cloud one).
        if self.embedder().is_some() {
            aliases.insert(
                imperium_engine::ratio::EMBEDDING_ALIAS.to_owned(),
                Some(self.settings().memory.embedding_model.trim().to_owned()),
            );
        }
        Ok(Harness {
            program: selection.resolved.program.clone(),
            source: selection.resolved.source.clone(),
            aliases,
            settings: selection.settings.clone(),
            headless: false,
            cost_cap: None,
            token_cap: None,
            card: imperium_engine::ratio::lang::frame::Card {
                max_output: None,
                window: None,
                prices: None,
                local,
                structured: imperium_engine::ratio::lang::frame::Structured::None,
                logprobs: false,
                thinking_cap: false,
                reasoning_stream: false,
            },
            tape: keeper.is_some().then_some(HarnessTape::Record),
            watch: keeper,
            keys,
            journal: store_journal,
            store: Arc::default(),
            limits: crate::harnesses::limits(&settings.ratio.limits),
        })
    }

    /// Records a session's selection with it, so a restart resumes the pinned version.
    pub(crate) fn record_harness(&self, id: &str, harness: &HarnessInfo, spec: &str) {
        let value = serde_json::json!({
            "spec": spec,
            "name": harness.name,
            "hash": harness.hash,
            "profile": harness.profile,
            // The session's mode when this was recorded: the journal of its changes.
            "mode": harness.mode(),
        });
        self.update_meta(id, |meta| {
            meta.insert(META_KEY.into(), value);
        });
    }

    /// The start profile a resumed session keeps: the one its meta recorded. A session recorded
    /// with a profile but without that record (written before it existed) whose profile no
    /// longer selects is refused, since what it narrowed cannot be known (fails closed).
    ///
    /// # Errors
    ///
    /// The refusal above, or a record that does not read.
    pub(crate) fn resumed_root_profile(
        &self,
        id: &str,
        selection: Option<&Result<Choice, String>>,
    ) -> Result<Option<RootProfile>, String> {
        let Some(meta) = std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            return Ok(None);
        };
        let Some(meta) = meta.as_object() else {
            return Ok(None);
        };
        let recorded = RootProfile::recorded(meta)?;
        if recorded.is_none()
            && let Some(profile) = meta
                .get(META_KEY)
                .and_then(|entry| entry.get("profile"))
                .and_then(|profile| profile.as_str())
            && let Some(Err(error)) = selection
        {
            return Err(format!(
                "the session started with the profile {profile}, which no longer selects \
                 ({error}); it is not resumed without that profile's tools and instructions"
            ));
        }
        Ok(recorded)
    }

    /// What a session's meta recorded as its selection: the spec and the pinned hash.
    pub(crate) fn recorded_harness(
        meta: &serde_json::Map<String, serde_json::Value>,
    ) -> Option<(String, Option<String>)> {
        let entry = meta.get(META_KEY)?;
        let spec = entry.get("spec")?.as_str()?.to_owned();
        let hash = entry
            .get("hash")
            .and_then(|h| h.as_str())
            .map(str::to_owned);
        Some((spec, hash))
    }

    /// What session `id` runs, as clients see it.
    pub(crate) fn session_harness_info(&self, id: &str) -> Option<HarnessInfo> {
        self.harness_infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    pub(crate) fn set_session_harness_info(&self, id: &str, info: Option<HarnessInfo>) {
        let mut infos = self
            .harness_infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match info {
            Some(info) => {
                infos.insert(id.to_owned(), info);
            }
            None => {
                infos.remove(id);
            }
        }
    }

    /// `session.control` `set_harness`: the root agent's next turns run `spec`. The program is
    /// compiled now and pinned; refused while a turn runs.
    ///
    /// # Errors
    ///
    /// `Err((code, message))`: a refused or unknown selection (`INVALID_PARAMS`), a turn running
    /// (`TURN_IN_PROGRESS`).
    pub(crate) async fn set_harness(
        &self,
        session: &Session,
        spec: &str,
    ) -> Result<(HarnessInfo, HarnessInfo, Vec<String>), (i32, String)> {
        use imperium_protocol::jsonrpc::codes;
        let id = session.id().to_owned();
        let settings = self.session_settings(&id);
        let environment_id = self
            .placements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .and_then(|p| p.environment_id.clone());
        let choice = self
            .select_harness(
                spec,
                &settings,
                Some(Path::new(session.project_dir())),
                environment_id.as_deref(),
            )
            .map_err(|e| (codes::INVALID_PARAMS, e))?;
        // A running session's tools, model and instructions are fixed when it starts: a profile
        // that carries any of them is selected by starting the session with it, never applied
        // in part (a tools narrowing must not fail open).
        if let Some(agent) = choice.agent()
            && let Some(what) = crate::harnesses::start_only(agent)
        {
            return Err((
                codes::INVALID_PARAMS,
                format!(
                    "the profile {} sets {what}, which apply only when a session starts: start \
                     the session with `harness: {}` (or in code mode, with `harness.select` \
                     naming it) instead of switching a running one",
                    agent.name, agent.name
                ),
            ));
        }
        let previous = self
            .session_harness_info(&id)
            .unwrap_or_else(HarnessInfo::native);
        let journal = self.remembered_journal(&id);
        let local = session.model().is_some_and(|model| {
            imperium_config::is_local_endpoint(model.split(':').next().unwrap_or(""))
        });
        let (harness, now, notices) = match choice {
            Choice::Native { profile, .. } => (
                None,
                HarnessInfo {
                    profile,
                    ..HarnessInfo::native()
                },
                Vec::new(),
            ),
            Choice::Ratio(mut selection) => {
                crate::eval::promote::apply_canaried(
                    &self.paths,
                    &id,
                    &mut selection,
                    imperium_api::time::unix_ms(),
                );
                let mut notices = selection.notices.clone();
                let built = self
                    .session_harness(
                        &mut notices,
                        &id,
                        journal.as_deref(),
                        &selection,
                        &settings,
                        local,
                    )
                    .map_err(|e| (codes::INTERNAL_ERROR, e))?;
                (Some(Arc::new(built)), info(&selection), notices)
            }
        };
        session
            .set_harness(harness)
            .await
            .map_err(|error| match error {
                imperium_engine::SwitchError::Busy => (
                    codes::SESSION_BUSY,
                    "a turn is running: the harness can change at the next turn boundary"
                        .to_owned(),
                ),
                other => (codes::INTERNAL_ERROR, other.to_string()),
            })?;
        self.record_harness(&id, &now, spec);
        self.set_session_harness_info(&id, Some(now.clone()));
        self.announce(
            imperium_protocol::methods::SESSION_UPDATED,
            self.summary(session),
        );
        Ok((now, previous, notices))
    }

    /// Has the live sessions `which` picks select their harness again, each at its next turn
    /// boundary: a promotion, a revert or a range change reaches them there.
    pub(crate) fn reselect_harness(
        self: &std::sync::Arc<Self>,
        which: impl Fn(&str, &HarnessInfo) -> bool,
    ) {
        let found: Vec<(String, String)> = self
            .harness_infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(id, info)| which(id, info))
            .map(|(id, info)| {
                let spec = info.profile.clone().unwrap_or_else(|| info.name.clone());
                (id.clone(), spec)
            })
            .collect();
        for (id, spec) in found {
            let state = std::sync::Arc::clone(self);
            tokio::spawn(async move {
                // A running turn keeps what it started with; wait for it to end.
                for _ in 0..1800 {
                    let Some(session) = state.session(&id) else {
                        return;
                    };
                    match state.set_harness(&session, &spec).await {
                        Err((code, _))
                            if code == imperium_protocol::jsonrpc::codes::SESSION_BUSY =>
                        {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        }
                        Err((_, error)) => {
                            tracing::warn!(session = %id, %error, "the harness was not selected again");
                            return;
                        }
                        Ok(_) => return,
                    }
                }
            });
        }
    }

    /// Whether a person reads this live session's turns. An unknown session is not attended.
    pub(crate) fn session_is_attended(&self, id: &str) -> bool {
        self.session(id)
            .is_some_and(|session| !session.is_background())
            && !self
                .session_record(id)
                .is_some_and(|record| super::helpers::recorded_unattended(&record))
    }

    /// The settings session `id` runs with: the user's, narrowed by its environment's own.
    pub(crate) fn session_settings(&self, id: &str) -> imperium_config::Settings {
        let environment = self
            .placements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .and_then(|p| p.environment_id.clone());
        self.environment_settings(environment.as_deref()).settings
    }

    /// The journal of a remembered session (one with a journal file), for its Ratio state.
    pub(crate) fn remembered_journal(&self, id: &str) -> Option<std::path::PathBuf> {
        let path = self.journal_path(id);
        path.exists().then_some(path)
    }

    /// `--print-prompt --harness`: the harness's entry applied to the engine's assembled
    /// prompt `template`. No model is called.
    ///
    /// # Errors
    ///
    /// `ratio.enabled` off, or a selection that does not resolve to a package.
    pub(crate) fn harness_preview(
        &self,
        spec: &str,
        template: &str,
    ) -> Result<(String, HarnessPromptPreview), String> {
        let settings = self.settings();
        let selection = match self.select_harness(spec, &settings, None, None)? {
            Choice::Ratio(selection) => selection,
            Choice::Native { .. } => {
                return Err(format!(
                    "{spec} runs the native loop: print it without --harness"
                ));
            }
        };
        // The profile's body is already in `template`: the preview's session composed it the
        // way a harness session does (`context.system_default`), so the bytes match.
        let program: &Program = &selection.resolved.program;
        let (kind, text, system) = match program.main_system() {
            Some(MainSystemText::Append(text)) => (
                "append",
                Some(text.clone()),
                imperium_api::framing::ratio::join_sections(&[template, &text]),
            ),
            Some(MainSystemText::Replace(text)) => {
                // Only `std` and `user` packages may replace the engine's prompt (D9).
                let may_replace = matches!(
                    selection.resolved.source.as_str(),
                    "std" | "user" | "user (shipped)"
                );
                if may_replace {
                    ("replace", Some(text.clone()), text)
                } else {
                    (
                        "append",
                        Some(text.clone()),
                        imperium_api::framing::ratio::join_sections(&[template, &text]),
                    )
                }
            }
            None => ("none", None, template.to_owned()),
        };
        Ok((
            system,
            HarnessPromptPreview {
                harness: info(&selection),
                main_system: kind.to_owned(),
                main_system_text: text,
                prompts: program.prompts.clone(),
                constants: program
                    .constants
                    .iter()
                    .map(|(name, text)| HarnessConstant {
                        name: name.clone(),
                        text: text.clone(),
                    })
                    .collect(),
            },
        ))
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;
    use imperium_protocol::methods::SessionMode::{Chat, Code};

    #[test]
    fn the_default_mode_is_chat_in_home_and_code_elsewhere_while_ratio_is_on() {
        let on = true;
        assert_eq!(DaemonState::default_mode(Some("home"), on), Chat);
        assert_eq!(DaemonState::default_mode(Some("proj"), on), Code);
        assert_eq!(DaemonState::default_mode(None, on), Chat);
        let off = false;
        assert_eq!(DaemonState::default_mode(Some("proj"), off), Chat);
        assert_eq!(DaemonState::default_mode(Some("home"), off), Chat);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use imperium_config::{Config, Layer, Paths};
    use imperium_protocol::methods::{EnvironmentCreateParams, EvalOptions};

    use super::*;

    const GREETER: &str = r#"meta {
  name: "greeter",
  version: "1.0.0",
  description: "A test entry",
}

pub const ROLE = "You greet the user before anything else."

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, system_append: prompt { system ROLE } }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  { text: "hi", status: ReplyStatus.done }
}
"#;

    /// An evaluation run (`--harness plugin:acme/greeter`) in an environment that switches the
    /// plugin off must not get the plugin's harness; in one that does not, it does.
    #[tokio::test]
    async fn an_evaluation_run_honours_the_environments_plugin_disables() {
        let home = tempfile::tempdir().unwrap();
        let plugins = tempfile::tempdir().unwrap();
        let acme = plugins.path().join("acme");
        let write = |path: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            acme.join(".claude-plugin/plugin.json"),
            r#"{"name": "acme"}"#,
        );
        write(acme.join("harnesses/greeter/main.ratio"), GREETER);
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings.ratio.enabled = true;
        settings.extensions.plugin_dirs = vec![plugins.path().to_path_buf()];
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        let folder = tempfile::tempdir().unwrap();
        let environment = state
            .environments()
            .create(EnvironmentCreateParams {
                name: "Work".into(),
                folders: vec![folder.path().display().to_string()],
                ..EnvironmentCreateParams::default()
            })
            .unwrap()
            .id;
        let options: EvalOptions = serde_json::from_value(serde_json::json!({
            "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"},
            "harness": "plugin:acme/greeter",
        }))
        .unwrap();
        let run = || {
            let prepared = Arc::new(crate::eval::Prepared::new(&options, false).unwrap());
            state
                .create_eval(Some(&environment), None, prepared, false)
                .map(|(session, _)| session)
        };

        // The plugin is on: the harness is found, so the run starts.
        let session = run().unwrap_or_else(|error| panic!("the harness is offered: {error}"));
        drop(session);

        // The environment switches the plugin off: the harness is not offered.
        state
            .environments()
            .set_plugin(&environment, "acme", false)
            .unwrap();
        let Err(error) = run() else {
            panic!("a plugin the environment disables must not supply the harness");
        };
        assert!(error.to_string().contains("acme"), "{error}");
    }

    /// An evaluation run in a folder whose sealed Ratio files need another secret store (a locked
    /// keychain) makes no key: it would take the place of theirs.
    #[tokio::test]
    async fn an_evaluation_run_makes_no_key_beside_sealed_files() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let sealed_by = crate::ratio_state::RatioState::new(
            paths.data_dir(),
            Arc::new(imperium_config::MemorySecrets::new()),
        );
        sealed_by.session_keys("s1").unwrap();
        let package = paths.config_dir().join("harnesses/greeter/main.ratio");
        std::fs::create_dir_all(package.parent().unwrap()).unwrap();
        std::fs::write(package, GREETER).unwrap();
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings.ratio.enabled = true;
        let secrets = Arc::new(imperium_config::LimitedSecrets::new(10));
        let state = DaemonState::with_secrets(paths, settings, None, secrets.clone());
        let project = tempfile::tempdir().unwrap();
        let options: EvalOptions = serde_json::from_value(serde_json::json!({
            "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"},
            "harness": "user:greeter",
        }))
        .unwrap();
        let prepared = Arc::new(crate::eval::Prepared::new(&options, false).unwrap());
        let folder = project.path().display().to_string();
        let (_session, _events) = state
            .create_eval(None, Some(&folder), prepared, false)
            .unwrap_or_else(|error| panic!("the run starts: {error}"));
        assert!(
            !secrets.names().iter().any(|name| name.contains("ratio")),
            "{:?}",
            secrets.names()
        );
        sealed_by.session_keys("s1").unwrap();
    }
}
