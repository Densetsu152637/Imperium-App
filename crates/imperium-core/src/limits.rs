//! Resource caps at the daemon: where the units will live (decided at start, before the lock),
//! the effective caps, and the record of every change to them.
//!
//! Three files under `<data>`:
//!
//! - `limits-status.json`: what `imperium limits status` reports (the mechanism, the cgroup root,
//!   the effective caps);
//! - `limits-seen.json`: the effective caps and mechanism the daemon last ran with, so a raised
//!   cap or a changed `limits.mode` is noticed whatever its source (a tier-0 command editing
//!   `config.toml` included: not prevented, never silent);
//! - `limits-journal.json`: one entry for every start and every announced change, with its source.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use imperium_api::time::unix_ms;
use imperium_config::{Effective, LimitMode, LimitsStatus, Paths};
use imperium_limits::{
    Caps, Class, Config, Launcher, Limits, Mechanism,
    delegation::{Outcome, Via},
};
use imperium_local::caps::{ModelNotice, ModelPlan};
use imperium_protocol::jsonrpc::Notification;
use imperium_protocol::limits::{RESOURCE_LIMITED, ResourceAction, ResourceLimited};
use imperium_tools::{CapScope, LimitNotice, Plan};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

mod files;
use files::{JOURNAL, read_journal, read_json, write_or_log};

/// Most journal entries kept.
const KEEP: usize = 500;
/// The caps of the local search server (the `search` class). They are fixed: no setting changes
/// them, and `limits.mode` alone lifts them.
const SEARCH_CAPS: imperium_config::ClassCaps = imperium_config::ClassCaps {
    memory_bytes: 1 << 30,
    processes: 32,
    tasks: 512,
    cpu_percent: None,
};
/// How often the settings files are checked for a change made behind the daemon's back.
const WATCH: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize, Deserialize)]
struct Seen {
    mechanism: String,
    root: Option<String>,
    effective: Effective,
}

/// One line of the journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub at_unix_ms: u64,
    /// `start` or `raised`.
    pub kind: String,
    /// What made the change: `start`, `config.set from process 4242`, `a file changed while
    /// running`, an environment variable.
    pub source: String,
    pub summary: String,
}

/// The daemon's caps: the mechanism chosen at start and the effective values now.
pub struct LimitsState {
    paths: Paths,
    outcome: Outcome,
    started_unix_ms: u64,
    inner: Mutex<Inner>,
    /// The units' host: every command starts in one of its cap units. `None` when it could not
    /// be set up (then commands start with no unit, as before).
    limits: Option<Arc<Limits>>,
    /// Why `limits` is `None`.
    setup_error: Option<String>,
}

struct Inner {
    effective: Effective,
    ram_bytes: u64,
    files: Vec<Option<(SystemTime, u64)>>,
}

static STATE: OnceLock<Arc<LimitsState>> = OnceLock::new();

/// Where `resource.limited` goes: every connected client.
static ANNOUNCE: OnceLock<broadcast::Sender<Notification>> = OnceLock::new();

/// Sends `notification` to the connected clients, when anything listens.
pub(crate) fn announce(notification: Notification) {
    if let Some(announcements) = ANNOUNCE.get() {
        let _ = announcements.send(notification);
    }
}

/// Connects the notices to the daemon's clients.
pub(crate) fn connect(announcements: broadcast::Sender<Notification>) {
    let _ = ANNOUNCE.set(announcements);
}

/// The caps a group (a session's aggregate, the total) carries: none in `warn` mode, which sets
/// no enforced limit anywhere.
fn enforced_group_caps(effective: &Effective, caps: &imperium_config::GroupCaps) -> Caps {
    if effective.mode == LimitMode::Warn {
        Caps::default()
    } else {
        group_caps(caps)
    }
}

fn group_caps(caps: &imperium_config::GroupCaps) -> Caps {
    Caps {
        memory_bytes: Some(caps.memory_bytes),
        processes: Some(caps.processes),
        tasks: Some(caps.tasks),
        cpu_percent: None,
    }
}

/// The units' host for this daemon: the total's caps, the delegated subtree when there is one,
/// and this executable's hidden `limit` subcommand as the Linux launcher. Also the outcome the
/// units really run under: a subtree that was chosen but cannot be opened (a partial delegation)
/// falls back to rlimits and the poll rather than leaving the daemon with no units. The error is
/// why there are none at all.
fn make_limits(outcome: &Outcome, effective: &Effective) -> (Result<Arc<Limits>, String>, Outcome) {
    let launcher = std::env::current_exe().ok().map(|program| Launcher {
        program,
        args: vec![std::ffi::OsString::from("limit")],
    });
    let build = |cgroup_root: Option<PathBuf>| {
        Limits::new(Config {
            total: enforced_group_caps(effective, &effective.total),
            cgroup_root,
            launcher: launcher.clone(),
        })
    };
    let root = match outcome.mechanism {
        Mechanism::Cgroup => outcome.root.clone(),
        _ => None,
    };
    match build(root.clone()) {
        Ok(limits) => (Ok(Arc::new(limits)), outcome.clone()),
        Err(error) if root.is_some() => {
            tracing::warn!(%error, "resource caps: the delegated cgroup could not be opened; commands use rlimits and the poll");
            let mut fallback = outcome.clone();
            fallback.mechanism = Mechanism::RlimitPoll;
            fallback.root = None;
            fallback.via = None;
            fallback
                .reasons
                .push(format!("the delegated cgroup could not be opened: {error}"));
            match build(None) {
                Ok(limits) => (Ok(Arc::new(limits)), fallback),
                Err(error) => (Err(error.to_string()), fallback),
            }
        }
        Err(error) => (Err(error.to_string()), outcome.clone()),
    }
}

/// Whether this daemon honours `IMPERIUM_CGROUP_ROOT`: only one that was not started on demand
/// (`--exit-when-idle`), because an on-demand start can inherit the environment of whatever
/// started it.
#[must_use]
pub fn configured_root(on_demand: bool) -> Option<PathBuf> {
    if on_demand {
        return None;
    }
    std::env::var_os("IMPERIUM_CGROUP_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The mechanism and root, chosen before the daemon takes its lock.
#[must_use]
pub fn bootstrap(on_demand: bool) -> Outcome {
    let outcome = imperium_limits::delegation::bootstrap_for(configured_root(on_demand));
    match outcome.mechanism {
        Mechanism::Cgroup => tracing::info!(
            root = ?outcome.root,
            "resource caps: units live in a delegated cgroup"
        ),
        other => tracing::info!(
            mechanism = other.as_str(),
            reasons = ?outcome.reasons,
            "resource caps: no delegated cgroup"
        ),
    }
    outcome
}

fn gaps(mechanism: Mechanism) -> Vec<String> {
    match mechanism {
        Mechanism::Job => vec!["tasks (Windows counts processes)".to_owned()],
        Mechanism::Cgroup => vec!["processes (Linux counts tasks, threads included)".to_owned()],
        Mechanism::RlimitPoll => vec![
            "cpu caps (no cgroup)".to_owned(),
            "session and total caps (no cgroup)".to_owned(),
        ],
        Mechanism::Poll => vec![
            "cpu caps (macOS has no hard cap)".to_owned(),
            "session and total caps (a later stage)".to_owned(),
        ],
    }
}

fn via_text(via: &Option<Via>) -> Option<String> {
    via.as_ref().map(|via| match via {
        Via::Delegated => "already delegated".to_owned(),
        Via::Scope(name) => format!("scope {name}"),
        Via::Configured => "IMPERIUM_CGROUP_ROOT".to_owned(),
    })
}

impl LimitsState {
    fn journal_path(&self) -> PathBuf {
        self.paths.data_dir().join("limits-journal.json")
    }

    fn seen_path(&self) -> PathBuf {
        self.paths.data_dir().join("limits-seen.json")
    }

    /// Appends to the journal and logs it where a person looks.
    fn journal(&self, kind: &str, source: &str, summary: String) {
        tracing::warn!(kind, source, "resource caps: {summary}");
        let path = self.journal_path();
        let _guard = JOURNAL.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(mut entries) = read_journal(&path) else {
            return;
        };
        entries.push(Entry {
            at_unix_ms: unix_ms(),
            kind: kind.to_owned(),
            source: source.to_owned(),
            summary,
        });
        if entries.len() > KEEP {
            entries.drain(..entries.len() - KEEP);
        }
        write_or_log(&path, &entries);
    }

    fn load(paths: &Paths) -> Option<(Effective, u64)> {
        let config = imperium_config::load(paths, None, std::env::vars()).ok()?;
        let settings = config.settings().ok()?;
        let ram = imperium_config::ram_for(settings.hardware.ram_mb);
        Some((settings.limits.effective(ram), ram))
    }

    fn file_stamps(paths: &Paths) -> Vec<Option<(SystemTime, u64)>> {
        [paths.user_config_file(), paths.app_models_file()]
            .iter()
            .map(|file| {
                let meta = std::fs::metadata(file).ok()?;
                Some((meta.modified().ok()?, meta.len()))
            })
            .collect()
    }

    fn write_status(&self, inner: &Inner) {
        let status = LimitsStatus {
            pid: std::process::id(),
            mechanism: self.outcome.mechanism.as_str().to_owned(),
            root: self
                .outcome
                .root
                .as_ref()
                .map(|root| root.display().to_string()),
            via: via_text(&self.outcome.via),
            reasons: self.outcome.reasons.clone(),
            ram_bytes: inner.ram_bytes,
            started_unix_ms: self.started_unix_ms,
            not_enforced: gaps(self.outcome.mechanism),
            setup_error: self.setup_error.clone(),
            effective: inner.effective.clone(),
        };
        write_or_log(
            &imperium_config::limits_status_file(self.paths.data_dir()),
            &status,
        );
    }

    /// Records this start (the mechanism and root, and anything raised since the last one) and
    /// publishes the status. Returns the state, also reachable through [`state`].
    pub fn start(paths: &Paths, outcome: Outcome) -> Option<Arc<Self>> {
        Self::start_with(paths, outcome, true)
    }

    /// [`LimitsState::start`] with no cap units, as a daemon whose units could not be set up.
    /// For tests; there is no such switch in a release build.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn start_without_units(paths: &Paths, outcome: Outcome) -> Option<Arc<Self>> {
        Self::start_with(paths, outcome, false)
    }

    fn start_with(paths: &Paths, outcome: Outcome, units: bool) -> Option<Arc<Self>> {
        let (effective, ram_bytes) = Self::load(paths)?;
        let (limits, outcome) = if units {
            make_limits(&outcome, &effective)
        } else {
            (Err("this daemon was started without them".into()), outcome)
        };
        let (limits, setup_error) = match limits {
            Ok(limits) => (Some(limits), None),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "resource caps could not be set up: {}",
                    imperium_config::without_units(effective.mode)
                );
                (None, Some(error))
            }
        };
        let state = Arc::new(Self {
            paths: paths.clone(),
            outcome: outcome.clone(),
            started_unix_ms: unix_ms(),
            inner: Mutex::new(Inner {
                effective: effective.clone(),
                ram_bytes,
                files: Self::file_stamps(paths),
            }),
            limits,
            setup_error,
        });
        let mechanism = state.outcome.mechanism.as_str().to_owned();
        let root = state
            .outcome
            .root
            .as_ref()
            .map(|root| root.display().to_string());
        state.journal(
            "start",
            "start",
            format!(
                "mechanism {mechanism}{}{}",
                root.as_ref()
                    .map(|root| format!(", root {root}"))
                    .unwrap_or_default(),
                via_text(&state.outcome.via)
                    .map(|via| format!(" ({via})"))
                    .unwrap_or_default()
            ),
        );
        if let Some(seen) = read_json::<Seen>(&state.seen_path()) {
            if seen.mechanism != mechanism || seen.root != root {
                state.journal(
                    "start",
                    "start",
                    format!(
                        "the mechanism changed since the last start: {} {} -> {mechanism} {}",
                        seen.mechanism,
                        seen.root.as_deref().unwrap_or("(no cgroup)"),
                        root.as_deref().unwrap_or("(no cgroup)")
                    ),
                );
            }
            let raised = effective.raised_over(&seen.effective);
            if !raised.is_empty() {
                state.journal(
                    "raised",
                    "the settings changed between starts (a file or an environment variable)",
                    raised.join("; "),
                );
            }
        }
        write_or_log(
            &state.seen_path(),
            &Seen {
                mechanism,
                root,
                effective,
            },
        );
        state.write_status(&state.inner.lock().unwrap_or_else(PoisonError::into_inner));
        Some(state)
    }

    /// The units that still run, with their use (none when the daemon has no units).
    #[must_use]
    pub(crate) fn live_units(&self) -> Vec<imperium_limits::LiveUnit> {
        self.limits
            .as_ref()
            .map_or_else(Vec::new, |limits| limits.live_units())
    }

    /// Stops the unit [`LimitsState::live_units`] listed as `id`.
    pub(crate) fn stop_unit(&self, id: u64) {
        if let Some(limits) = &self.limits {
            limits.stop_unit(id);
        }
    }

    pub(crate) fn data_dir(&self) -> PathBuf {
        self.paths.data_dir().to_path_buf()
    }

    /// The caps in force now.
    #[must_use]
    pub fn effective(&self) -> Effective {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .effective
            .clone()
    }

    /// Reads the settings again; a raised cap or a changed mode is announced with `source`.
    /// Running units keep their caps; units started afterwards get the new ones.
    pub fn refresh(&self, source: &str) {
        let Some((effective, ram_bytes)) = Self::load(&self.paths) else {
            return;
        };
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.files = Self::file_stamps(&self.paths);
        if effective == inner.effective && ram_bytes == inner.ram_bytes {
            return;
        }
        let raised = effective.raised_over(&inner.effective);
        let groups_changed = effective.mode != inner.effective.mode
            || effective.session != inner.effective.session
            || effective.total != inner.effective.total;
        inner.effective = effective.clone();
        inner.ram_bytes = ram_bytes;
        write_or_log(
            &self.seen_path(),
            &Seen {
                mechanism: self.outcome.mechanism.as_str().to_owned(),
                root: self
                    .outcome
                    .root
                    .as_ref()
                    .map(|root| root.display().to_string()),
                effective: effective.clone(),
            },
        );
        self.write_status(&inner);
        drop(inner);
        if groups_changed {
            self.apply_groups(&effective);
        }
        if !raised.is_empty() {
            self.journal("raised", source, raised.join("; "));
        }
    }

    /// Sets the total and every session's aggregate again: `limits.mode` or their caps
    /// changed. In `warn` mode they carry no cap; leaving it restores them.
    fn apply_groups(&self, effective: &Effective) {
        let Some(limits) = &self.limits else {
            return;
        };
        if let Err(error) = limits.set_total(enforced_group_caps(effective, &effective.total)) {
            tracing::warn!(%error, "resource caps: the total could not be set");
        }
        imperium_tools::cap_groups_changed(
            effective.mode == LimitMode::Warn,
            group_caps(&effective.session),
        );
    }

    /// Whether `config.toml` or the app settings file changed since they were last read.
    fn files_changed(&self) -> bool {
        let now = Self::file_stamps(&self.paths);
        now != self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .files
    }
}

/// Keeps `state` for the daemon's life and checks the settings files every few seconds for a
/// change made behind its back (a command editing `config.toml`): the change applies to new
/// units and is announced like any other.
pub fn install(state: Arc<LimitsState>) {
    if STATE.set(Arc::clone(&state)).is_err() {
        return;
    }
    // Model servers follow `limits.models`. Installed with no units too: `enforce` then refuses
    // to start one.
    imperium_local::caps::install(
        Arc::clone(&state) as Arc<dyn imperium_local::caps::ModelCapSource>
    );
    // Installed with no units too: it then plans none, and refuses what `enforce` does not let
    // run without its caps.
    imperium_tools::install_cap_source(Arc::clone(&state) as Arc<dyn imperium_tools::CapSource>);
    // The low-memory watchdog, which `limits.watchdog` alone switches off.
    crate::watchdog::start(Arc::clone(&state));
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(WATCH);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if state.files_changed() {
                let state = Arc::clone(&state);
                let _ = tokio::task::spawn_blocking(move || {
                    state.refresh("a settings file changed while the daemon ran");
                })
                .await;
            }
        }
    });
}

impl LimitsState {
    /// The unit a terminal's shell is adopted into (S2: the `terminal` class, no caps); `None`
    /// when the daemon has no units.
    #[must_use]
    pub fn terminal_unit(&self, session: &str) -> Option<imperium_pty::UnitRequest> {
        Some(imperium_pty::UnitRequest {
            limits: Arc::clone(self.limits.as_ref()?),
            session: Some(session.to_owned()),
            label: "terminal".to_owned(),
        })
    }

    /// Whether caps are enforced (`limits.mode = "enforce"`), the mode in which a terminal that
    /// cannot be capped is refused (L13).
    #[must_use]
    pub fn enforcing(&self) -> bool {
        self.effective().mode == LimitMode::Enforce
    }

    /// The `command` caps a terminal reached from outside the desktop gate runs under (L13);
    /// `None` when caps are off or only warn.
    #[must_use]
    pub fn terminal_command_caps(&self) -> Option<Caps> {
        let effective = self.effective();
        if effective.mode != LimitMode::Enforce {
            return None;
        }
        let caps = &effective.commands;
        Some(Caps {
            memory_bytes: Some(caps.memory_bytes),
            processes: Some(caps.processes),
            tasks: Some(caps.tasks),
            cpu_percent: caps.cpu_percent,
        })
    }
}

/// A notice names the setting of its class (`limits.<class>.…`). The `search` class has none, so
/// its notices name `limits.mode`, the one setting that changes what its caps do.
fn name_a_real_setting(mut notice: LimitNotice) -> LimitNotice {
    if notice.class == Class::Search.as_str() && notice.setting.starts_with("limits.search.") {
        notice.message = notice.message.replace(&notice.setting, "limits.mode");
        notice.setting = "limits.mode".to_owned();
    }
    notice
}

impl imperium_tools::CapSource for LimitsState {
    fn plan(&self, class: Class, scope: &CapScope) -> Option<Plan> {
        self.plan_with_inline(class, scope, Default::default())
    }

    fn plan_with_inline(
        &self,
        class: Class,
        scope: &CapScope,
        inline: imperium_tools::McpCaps,
    ) -> Option<Plan> {
        let limits = self.limits.as_ref()?;
        let effective = self.effective();
        if effective.mode == LimitMode::Off {
            return None;
        }
        let inline_mcp;
        let caps = match class {
            Class::Command => scope
                .environment
                .as_ref()
                .and_then(|environment| effective.environments.get(environment))
                .unwrap_or(&effective.commands),
            Class::Mcp => {
                let fallback = scope
                    .server
                    .as_ref()
                    .and_then(|server| effective.servers.get(server))
                    .unwrap_or(&effective.mcp);
                inline_mcp = imperium_config::NamedLimits {
                    memory_mb: inline.memory_mb,
                    processes: inline.processes,
                }
                .apply_to_mcp(fallback);
                &inline_mcp
            }
            Class::Hook => &effective.hooks,
            Class::Browser => &effective.browser,
            Class::Search => &SEARCH_CAPS,
            Class::Lookup => &effective.lookup,
            Class::Lsp => &effective.lsp,
            Class::Internal => &effective.internal,
            // The other classes get their units in later stages.
            _ => return None,
        };
        Some(Plan {
            limits: Arc::clone(limits),
            caps: Caps {
                memory_bytes: Some(caps.memory_bytes),
                processes: Some(caps.processes),
                tasks: Some(caps.tasks),
                cpu_percent: caps.cpu_percent,
            },
            warn: effective.mode == LimitMode::Warn,
            // Applied (and lifted in warn mode) by the tools, which also take its containers'
            // memory off it.
            session: scope
                .session
                .as_ref()
                .map(|_| group_caps(&effective.session)),
        })
    }

    fn requires_unit(&self, class: Class) -> bool {
        self.limits.is_none()
            && matches!(
                class,
                Class::Mcp | Class::Browser | Class::Lookup | Class::Lsp
            )
            && self.enforcing()
    }

    fn notice(&self, notice: LimitNotice) {
        let notice = name_a_real_setting(notice);
        tracing::warn!(
            class = notice.class,
            limit = notice.limit,
            action = notice.action,
            unit = %notice.unit,
            "resource caps: {}",
            notice.message
        );
        let Some(announcements) = ANNOUNCE.get() else {
            return;
        };
        let action = match notice.action {
            "stopped" => ResourceAction::Stopped,
            "refused_start" => ResourceAction::RefusedStart,
            "near_limit" => ResourceAction::NearLimit,
            _ => ResourceAction::Warned,
        };
        let params = ResourceLimited {
            session_id: notice.session_id,
            agent_id: notice.agent_id,
            class: notice.class.to_owned(),
            unit: notice.unit,
            limit: notice.limit.to_owned(),
            value: notice.value,
            peak: notice.peak,
            action,
            setting: notice.setting,
            message: notice.message,
        };
        if let Ok(params) = serde_json::to_value(params) {
            // No receiver just means no client is connected.
            let _ = announcements.send(Notification::new(RESOURCE_LIMITED, params));
        }
    }
}

impl imperium_local::caps::ModelCapSource for LimitsState {
    fn plan(&self) -> ModelPlan {
        let (effective, ram_bytes) = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (inner.effective.clone(), inner.ram_bytes)
        };
        // The machine's memory less the watchdog's reserve; 0 (no ceiling) only when the
        // memory is unknown.
        let ceiling_bytes = match ram_bytes {
            0 => 0,
            ram => ram.saturating_sub(effective.reserve_bytes).max(1),
        };
        ModelPlan {
            mode: effective.models_mode,
            limits: self.limits.clone(),
            margin_bytes: effective.models_margin_mb.saturating_mul(1 << 20),
            ceiling_bytes,
        }
    }

    fn notice(&self, notice: ModelNotice) {
        // The same `resource.limited` path as every other class; a model server belongs to no
        // one session.
        imperium_tools::CapSource::notice(
            self,
            LimitNotice {
                session_id: None,
                agent_id: None,
                class: Class::Model.as_str(),
                unit: notice.unit,
                limit: notice.limit,
                value: notice.value,
                peak: notice.peak,
                action: notice.action,
                setting: notice.setting,
                message: notice.message,
            },
        );
    }
}

/// The daemon's caps, once it has started them.
#[must_use]
pub fn state() -> Option<&'static Arc<LimitsState>> {
    STATE.get()
}

/// Whether this daemon can put a program in a cap unit of its own.
pub(crate) fn units_available() -> bool {
    current().is_some_and(|state| state.limits.is_some())
}

/// What a test installs in place of [`install`]'s global state.
#[cfg(feature = "testing")]
static OVERRIDE: Mutex<Option<Arc<LimitsState>>> = Mutex::new(None);

/// Makes `state` the daemon's caps for terminals in this process, or `None` to go back to the
/// installed ones. For tests; there is no such switch in a release build.
#[cfg(feature = "testing")]
pub fn set_state_for_tests(state: Option<Arc<LimitsState>>) {
    *OVERRIDE.lock().unwrap_or_else(PoisonError::into_inner) = state;
}

/// The caps in force for a new terminal: the installed state (or a test's).
pub(crate) fn current() -> Option<Arc<LimitsState>> {
    #[cfg(feature = "testing")]
    if let Some(state) = OVERRIDE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        return Some(state);
    }
    STATE.get().cloned()
}

/// A setting changed through `config.set` (`peer` is the caller's process id when known).
pub(crate) fn config_changed(key: &str, peer: Option<u32>) {
    if key != "limits" && !key.starts_with("limits.") && key != "hardware.ram_mb" {
        return;
    }
    if let Some(state) = state() {
        let source = match peer {
            Some(pid) => format!("config.set {key} from process {pid}"),
            None => format!("config.set {key}"),
        };
        state.refresh(&source);
    }
}

/// The journal, oldest first.
#[must_use]
pub fn journal(paths: &Paths) -> Vec<Entry> {
    read_journal(&paths.data_dir().join("limits-journal.json")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::files::write_json;
    use super::*;

    fn start(outcome: Outcome) -> Arc<LimitsState> {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        LimitsState::start(&paths, outcome).expect("the daemon's caps")
    }

    #[test]
    fn the_search_server_has_a_capped_unit_of_its_own_class() {
        let state = start(Outcome {
            mechanism: Mechanism::RlimitPoll,
            root: None,
            via: None,
            reasons: Vec::new(),
        });
        let plan = imperium_tools::CapSource::plan(&*state, Class::Search, &CapScope::default())
            .expect("a unit for the search server");
        assert_eq!(
            plan.caps,
            Caps {
                memory_bytes: Some(1 << 30),
                processes: Some(32),
                tasks: Some(512),
                cpu_percent: None,
            }
        );
    }

    #[test]
    fn the_reference_server_unit_has_the_lookup_caps() {
        let state = start(Outcome {
            mechanism: Mechanism::RlimitPoll,
            root: None,
            via: None,
            reasons: Vec::new(),
        });
        let plan = imperium_tools::CapSource::plan(&*state, Class::Lookup, &CapScope::default())
            .expect("a unit for the reference server");
        assert_eq!(
            plan.caps,
            Caps {
                memory_bytes: Some(1 << 30),
                processes: Some(4),
                tasks: Some(256),
                cpu_percent: None,
            }
        );
    }

    /// The keys are in the settings table and in the user-only class, as every `limits.*` is.
    #[test]
    fn the_lookup_limits_are_registered_and_the_users_alone() {
        use imperium_policy::settings::{agent_settable, user_only_class};
        for key in [
            "limits.lookup.memory_mb",
            "limits.lookup.processes",
            "limits.lookup.cpu_percent",
        ] {
            assert!(
                imperium_config::SETTINGS.iter().any(|def| def.key == key),
                "{key}"
            );
            assert!(user_only_class(key) && !agent_settable(key), "{key}");
        }
    }

    #[test]
    fn a_search_notice_names_a_setting_that_exists() {
        let notice = |class: &'static str, setting: &str| LimitNotice {
            session_id: None,
            agent_id: None,
            class,
            unit: "u".into(),
            limit: "memory",
            value: 1,
            peak: 1,
            action: "stopped",
            setting: setting.into(),
            message: format!("the user's setting {setting}"),
        };
        let search = name_a_real_setting(notice("search", "limits.search.memory_mb"));
        assert_eq!(search.setting, "limits.mode");
        assert_eq!(search.message, "the user's setting limits.mode");
        // A cap of the total, and another class's own, are left as they are.
        for (class, setting) in [
            ("search", "limits.total.memory_mb"),
            ("mcp", "limits.mcp.memory_mb"),
        ] {
            assert_eq!(name_a_real_setting(notice(class, setting)).setting, setting);
        }
    }

    #[test]
    fn a_cgroup_that_cannot_be_opened_falls_back_to_rlimits_and_the_poll() {
        let missing = tempfile::tempdir().unwrap().path().join("not-delegated");
        let state = start(Outcome {
            mechanism: Mechanism::Cgroup,
            root: Some(missing),
            via: None,
            reasons: Vec::new(),
        });
        assert!(state.terminal_unit("s").is_some(), "units exist");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(state.outcome.mechanism, Mechanism::RlimitPoll);
            assert!(state.outcome.root.is_none());
            assert!(
                state
                    .outcome
                    .reasons
                    .iter()
                    .any(|reason| reason.contains("could not be opened")),
                "{:?}",
                state.outcome.reasons
            );
        }
    }

    #[test]
    fn model_servers_are_planned_from_limits_models() {
        use imperium_local::caps::ModelCapSource;
        let state = start(bootstrap(false));
        let plan = ModelCapSource::plan(state.as_ref());
        assert_eq!(plan.mode, LimitMode::Warn, "the default for models");
        assert!(plan.limits.is_some());
        assert_eq!(plan.margin_bytes, 2048 << 20);
        assert!(plan.ceiling_bytes > 0);
    }

    #[test]
    fn the_real_bootstrap_gives_units_on_any_host() {
        let state = start(bootstrap(false));
        assert!(state.terminal_unit("s").is_some());
    }

    fn entry(n: u64) -> Entry {
        Entry {
            at_unix_ms: n,
            kind: "raised".into(),
            source: "test".into(),
            summary: n.to_string(),
        }
    }

    #[test]
    fn an_unreadable_journal_is_kept_as_a_backup_and_never_overwritten_blind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limits-journal.json");
        assert!(
            read_journal(&path).unwrap().is_empty(),
            "no file, no entries"
        );
        std::fs::write(&path, "{ not json").unwrap();
        assert!(read_journal(&path).unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            "{ not json",
            "the old content is kept"
        );
        // A path that is a folder cannot be read: nothing is written over it.
        let folder = dir.path().join("folder.json");
        std::fs::create_dir(&folder).unwrap();
        assert!(read_journal(&folder).is_none());
    }

    #[test]
    fn concurrent_writers_each_use_a_file_of_their_own_and_leave_valid_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.json");
        std::thread::scope(|scope| {
            for n in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    for m in 0..20 {
                        // A rename over a file another writer has just replaced may be refused on Windows.
                        let _ = write_json(path, &vec![entry(n * 100 + m)]);
                    }
                });
            }
        });
        let entries: Vec<Entry> = read_json(&path).unwrap();
        assert_eq!(entries.len(), 1);
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 1, "no temporary file is left: {left:?}");
    }
}
