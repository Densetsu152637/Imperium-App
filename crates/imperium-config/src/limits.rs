//! `[limits]`: the caps on every process Imperium starts (a command, an MCP server, a hook, the
//! browser, a daemon tool), the session aggregate and the total, and the daemon watchdog's reserve.
//!
//! Only the user's own layers (`config.toml` and the app layer Settings writes) can raise a cap.
//! Every other source can only lower one: an `IMPERIUM_LIMITS__*` variable
//! ([`narrow_environment`]) and a project's `.imperium/config.toml`
//! ([`LimitsSettings::narrow`]). A source is judged on the **effective** values, so `auto` and a
//! number compare by what they come to on this machine ([`Effective`]).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use toml::{Table, Value};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// The smallest cap a value may be saved as: a typo cannot make every command fail.
pub const MIN_MEMORY_MB: u64 = 64;
/// The fewest processes a cap may allow.
pub const MIN_PROCESSES: u64 = 8;
/// The lowest CPU cap, in percent of the whole machine.
pub const MIN_CPU_PERCENT: u64 = 5;

/// `auto` (the built-in default for this machine) or a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cap {
    #[default]
    Auto,
    Value(u64),
}

impl Serialize for Cap {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Cap::Auto => serializer.serialize_str("auto"),
            Cap::Value(value) => serializer.serialize_u64(*value),
        }
    }
}

impl<'de> Deserialize<'de> for Cap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Cap;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("\"auto\" or a whole number")
            }
            fn visit_str<E: de::Error>(self, text: &str) -> Result<Cap, E> {
                let text = text.trim();
                if text.eq_ignore_ascii_case("auto") {
                    Ok(Cap::Auto)
                } else {
                    text.parse().map(Cap::Value).map_err(|_| {
                        E::custom(format!("{text:?} is not \"auto\" or a whole number"))
                    })
                }
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Cap, E> {
                Ok(Cap::Value(value))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Cap, E> {
                u64::try_from(value)
                    .map(Cap::Value)
                    .map_err(|_| E::custom("a cap cannot be negative"))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl Cap {
    /// Parses `auto` or a whole number (a setting's text value).
    ///
    /// # Errors
    /// Anything else.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("auto") {
            Ok(Cap::Auto)
        } else {
            text.parse()
                .map(Cap::Value)
                .map_err(|_| format!("expected \"auto\" or a whole number, not {text:?}"))
        }
    }
}

/// What a cap does when a unit reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LimitMode {
    /// No cap anywhere (the watchdog keeps its own switch). Only the user can set it.
    Off,
    /// Notification limits only: a crossing is reported, nothing is enforced.
    Warn,
    /// OS-enforced caps.
    #[default]
    Enforce,
}

impl LimitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            LimitMode::Off => "off",
            LimitMode::Warn => "warn",
            LimitMode::Enforce => "enforce",
        }
    }
}

/// `limits.<class>`: the caps of one class of unit.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ClassLimits {
    /// MiB of the whole unit's memory, or `auto`.
    pub memory_mb: Cap,
    /// Processes in the unit (Windows and macOS), or `auto`. Linux's task cap follows it.
    pub processes: Cap,
    /// Percent of the whole machine's CPU; 0 is no cap.
    pub cpu_percent: u16,
}

/// `limits.mcp`: the `mcp` class, and the caps of servers by name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct McpLimits {
    pub memory_mb: Cap,
    pub processes: Cap,
    pub cpu_percent: u16,
    /// A server's own caps by name, wherever the server is defined (user layer only).
    pub servers: BTreeMap<String, NamedLimits>,
}

/// A cap set for one named server or environment: unset keeps the class's.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct NamedLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processes: Option<u64>,
}

/// `limits.environments."<id>"`: one environment's command caps (user layer only).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct EnvironmentLimits {
    pub commands: NamedLimits,
}

/// `limits.models`: model runtimes, which have their own mode and start in `warn`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ModelLimits {
    pub mode: LimitMode,
    /// MiB added above the residency planner's estimate before a model is stopped.
    pub margin_mb: u64,
}

impl Default for ModelLimits {
    fn default() -> Self {
        Self {
            mode: LimitMode::Warn,
            margin_mb: 2048,
        }
    }
}

/// `limits.session` and `limits.total`: the aggregates.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct GroupLimits {
    pub memory_mb: Cap,
    pub processes: Cap,
}

/// `limits.watchdog`: the daemon's low-memory watchdog.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WatchdogLimits {
    pub enabled: bool,
    /// MiB of free memory the watchdog keeps, or `auto`.
    pub reserve_mb: Cap,
}

impl Default for WatchdogLimits {
    fn default() -> Self {
        Self {
            enabled: true,
            reserve_mb: Cap::Auto,
        }
    }
}

/// The whole `[limits]` section.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct LimitsSettings {
    pub mode: LimitMode,
    pub commands: ClassLimits,
    pub mcp: McpLimits,
    pub hooks: ClassLimits,
    pub browser: ClassLimits,
    pub internal: ClassLimits,
    pub models: ModelLimits,
    pub session: GroupLimits,
    pub total: GroupLimits,
    pub watchdog: WatchdogLimits,
    pub environments: BTreeMap<String, EnvironmentLimits>,
}

/// What one class of unit may use on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassCaps {
    pub memory_bytes: u64,
    /// Windows' active-process limit and macOS' poll's count.
    pub processes: u32,
    /// Linux's `pids.max`, which counts threads as well as processes.
    pub tasks: u32,
    /// Percent of the whole machine; `None` is no cap.
    pub cpu_percent: Option<u16>,
}

/// What a session or the total may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupCaps {
    pub memory_bytes: u64,
    pub processes: u32,
    pub tasks: u32,
}

/// The settings resolved against this machine's memory: every number the daemon will enforce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effective {
    pub mode: LimitMode,
    pub models_mode: LimitMode,
    pub models_margin_mb: u64,
    pub commands: ClassCaps,
    pub mcp: ClassCaps,
    pub hooks: ClassCaps,
    pub browser: ClassCaps,
    pub internal: ClassCaps,
    pub session: GroupCaps,
    pub total: GroupCaps,
    pub watchdog_enabled: bool,
    pub reserve_bytes: u64,
    /// Servers named in the settings, with their caps.
    pub servers: BTreeMap<String, ClassCaps>,
    /// Environments named in the settings, with their command caps.
    pub environments: BTreeMap<String, ClassCaps>,
}

/// Tasks per process in each class's default (`pids.max` counts threads too).
const COMMAND_TASKS_PER_PROCESS: u64 = 16;
const MCP_TASKS_PER_PROCESS: u64 = 16;
const HOOK_TASKS_PER_PROCESS: u64 = 16;
const BROWSER_TASKS_PER_PROCESS: u64 = 8;
const INTERNAL_TASKS_PER_PROCESS: u64 = 8;
const SESSION_TASKS_PER_PROCESS: u64 = 8;
const TOTAL_TASKS_PER_PROCESS: u64 = 8;
/// The least an `auto` session or total memory cap comes to: what one command gets at least. A
/// share of little or unreadable memory would be 0, which stops every unit as soon as it starts.
const AUTO_GROUP_FLOOR: u64 = 2 * GIB;

fn mib(value: u64) -> u64 {
    value.saturating_mul(MIB)
}

fn narrow_u32(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn class_caps(
    memory: Cap,
    processes: Cap,
    cpu_percent: u16,
    default_memory: u64,
    default_processes: u64,
    tasks_per_process: u64,
) -> ClassCaps {
    let processes = match processes {
        Cap::Auto => default_processes,
        Cap::Value(value) => value,
    };
    ClassCaps {
        memory_bytes: match memory {
            // Derived from the machine's memory, which is not a whole MiB: round down so the
            // cap is one the kernel keeps unchanged (it rounds to a page, and reads back that).
            Cap::Auto => default_memory / MIB * MIB,
            Cap::Value(value) => mib(value),
        },
        processes: narrow_u32(processes),
        tasks: narrow_u32(processes.saturating_mul(tasks_per_process)),
        cpu_percent: (cpu_percent > 0).then_some(cpu_percent.min(100)),
    }
}

impl LimitsSettings {
    /// The settings resolved against `ram_bytes`, the machine's physical memory (the `[hardware]`
    /// override when there is one).
    #[must_use]
    pub fn effective(&self, ram_bytes: u64) -> Effective {
        let command_default = (ram_bytes / 4).clamp(2 * GIB, 16 * GIB);
        let commands = class_caps(
            self.commands.memory_mb,
            self.commands.processes,
            self.commands.cpu_percent,
            command_default,
            1024,
            COMMAND_TASKS_PER_PROCESS,
        );
        let mcp = class_caps(
            self.mcp.memory_mb,
            self.mcp.processes,
            self.mcp.cpu_percent,
            2 * GIB,
            256,
            MCP_TASKS_PER_PROCESS,
        );
        let hooks = class_caps(
            self.hooks.memory_mb,
            self.hooks.processes,
            self.hooks.cpu_percent,
            2 * GIB,
            64,
            HOOK_TASKS_PER_PROCESS,
        );
        let browser = class_caps(
            self.browser.memory_mb,
            self.browser.processes,
            self.browser.cpu_percent,
            4 * GIB,
            512,
            BROWSER_TASKS_PER_PROCESS,
        );
        let internal = class_caps(
            self.internal.memory_mb,
            self.internal.processes,
            self.internal.cpu_percent,
            2 * GIB,
            128,
            INTERNAL_TASKS_PER_PROCESS,
        );
        let reserve_bytes = match self.watchdog.reserve_mb {
            Cap::Auto => (ram_bytes / 100 * 8).max(2 * GIB),
            Cap::Value(value) => mib(value),
        };
        let session = {
            let caps = class_caps(
                self.session.memory_mb,
                self.session.processes,
                0,
                (ram_bytes / 2).clamp(AUTO_GROUP_FLOOR, 48 * GIB),
                4096,
                SESSION_TASKS_PER_PROCESS,
            );
            GroupCaps {
                memory_bytes: caps.memory_bytes,
                processes: caps.processes,
                tasks: caps.tasks,
            }
        };
        let total = {
            let caps = class_caps(
                self.total.memory_mb,
                self.total.processes,
                0,
                (ram_bytes / 4 * 3)
                    .saturating_sub(reserve_bytes)
                    .max(AUTO_GROUP_FLOOR),
                8192,
                TOTAL_TASKS_PER_PROCESS,
            );
            GroupCaps {
                memory_bytes: caps.memory_bytes,
                processes: caps.processes,
                tasks: caps.tasks,
            }
        };
        let named = |named: &NamedLimits, class: &ClassCaps, tasks_per_process: u64| {
            let processes = named.processes.unwrap_or(u64::from(class.processes));
            ClassCaps {
                memory_bytes: named.memory_mb.map_or(class.memory_bytes, mib),
                processes: narrow_u32(processes),
                tasks: if named.processes.is_some() {
                    narrow_u32(processes.saturating_mul(tasks_per_process))
                } else {
                    class.tasks
                },
                cpu_percent: class.cpu_percent,
            }
        };
        Effective {
            mode: self.mode,
            models_mode: self.models.mode,
            models_margin_mb: self.models.margin_mb,
            servers: self
                .mcp
                .servers
                .iter()
                .map(|(name, limits)| (name.clone(), named(limits, &mcp, MCP_TASKS_PER_PROCESS)))
                .collect(),
            environments: self
                .environments
                .iter()
                .map(|(id, env)| {
                    (
                        id.clone(),
                        named(&env.commands, &commands, COMMAND_TASKS_PER_PROCESS),
                    )
                })
                .collect(),
            commands,
            mcp,
            hooks,
            browser,
            internal,
            session,
            total,
            watchdog_enabled: self.watchdog.enabled,
            reserve_bytes,
        }
    }

    /// Refuses values below the floors (64 MiB, 8 processes, 5% CPU), so a typo cannot make every
    /// command fail.
    ///
    /// # Errors
    /// The first value below its floor.
    pub fn validate(&self) -> Result<(), String> {
        let memory = |key: &str, cap: Cap| match cap {
            Cap::Value(value) if value < MIN_MEMORY_MB => Err(format!(
                "limits.{key}: {value} MiB is below the {MIN_MEMORY_MB} MiB minimum"
            )),
            _ => Ok(()),
        };
        let processes = |key: &str, cap: Cap| match cap {
            Cap::Value(value) if value < MIN_PROCESSES => Err(format!(
                "limits.{key}: {value} processes is below the minimum of {MIN_PROCESSES}"
            )),
            _ => Ok(()),
        };
        let cpu = |key: &str, percent: u16| {
            if percent == 0 || (MIN_CPU_PERCENT..=100).contains(&u64::from(percent)) {
                Ok(())
            } else {
                Err(format!(
                    "limits.{key}: {percent}% is not 0 (no cap) or {MIN_CPU_PERCENT} to 100"
                ))
            }
        };
        for (name, class) in [
            ("commands", &self.commands),
            ("hooks", &self.hooks),
            ("browser", &self.browser),
            ("internal", &self.internal),
        ] {
            memory(&format!("{name}.memory_mb"), class.memory_mb)?;
            processes(&format!("{name}.processes"), class.processes)?;
            cpu(&format!("{name}.cpu_percent"), class.cpu_percent)?;
        }
        memory("mcp.memory_mb", self.mcp.memory_mb)?;
        processes("mcp.processes", self.mcp.processes)?;
        cpu("mcp.cpu_percent", self.mcp.cpu_percent)?;
        for (group, limits) in [("session", &self.session), ("total", &self.total)] {
            memory(&format!("{group}.memory_mb"), limits.memory_mb)?;
            processes(&format!("{group}.processes"), limits.processes)?;
        }
        memory("watchdog.reserve_mb", self.watchdog.reserve_mb)?;
        let named = |key: String, limits: &NamedLimits| {
            memory(
                &format!("{key}.memory_mb"),
                limits.memory_mb.map_or(Cap::Auto, Cap::Value),
            )?;
            processes(
                &format!("{key}.processes"),
                limits.processes.map_or(Cap::Auto, Cap::Value),
            )
        };
        for (name, limits) in &self.mcp.servers {
            named(format!("mcp.servers.{name}"), limits)?;
        }
        for (id, env) in &self.environments {
            named(format!("environments.{id}.commands"), &env.commands)?;
        }
        Ok(())
    }

    /// Which of the leaves in `requested` (a `limits` table from a source that may only lower
    /// caps) are no wider than these settings, which hold the user's own values. Returns the
    /// accepted leaves as a table (to merge over these settings) and one line per leaf refused.
    #[must_use]
    pub fn narrow(&self, requested: &Table, ram_bytes: u64) -> (Table, Vec<String>) {
        let base_table = match Value::try_from(self) {
            Ok(Value::Table(table)) => table,
            _ => return (Table::new(), vec!["limits: could not be read".to_owned()]),
        };
        let base = self.effective(ram_bytes);
        let mut leaves = Vec::new();
        flatten(requested, &mut Vec::new(), &mut leaves);
        let mut accepted = Table::new();
        let mut refused = Vec::new();
        for (path, value) in leaves {
            let key = format!("limits.{}", path.join("."));
            let mut candidate = base_table.clone();
            set_path(&mut candidate, &path, value.clone());
            let verdict = Value::Table(candidate)
                .try_into::<LimitsSettings>()
                .map_err(|error| error.to_string())
                .and_then(|settings| settings.validate().map(|()| settings))
                .map(|settings| settings.effective(ram_bytes));
            match verdict {
                Ok(effective) if effective.not_wider_than(&base) => {
                    set_path(&mut accepted, &path, value);
                }
                Ok(_) => refused.push(format!(
                    "{key} = {value} was ignored: only your own config can raise a cap or turn \
                     protection down"
                )),
                Err(error) => refused.push(format!("{key} was ignored: {error}")),
            }
        }
        (accepted, refused)
    }

    /// These settings with the table `accepted` (from [`LimitsSettings::narrow`]) merged over
    /// them.
    #[must_use]
    pub fn with(&self, accepted: &Table) -> LimitsSettings {
        let Ok(Value::Table(mut table)) = Value::try_from(self) else {
            return self.clone();
        };
        merge(&mut table, accepted.clone());
        Value::Table(table)
            .try_into()
            .unwrap_or_else(|_| self.clone())
    }
}

impl Effective {
    /// Whether nothing here is wider than `base`: no cap higher, no CPU cap dropped, no mode
    /// further from `enforce`, the watchdog still on with at least its reserve, and a named
    /// server or environment no higher than the cap it replaces.
    #[must_use]
    pub fn not_wider_than(&self, base: &Effective) -> bool {
        let class = |new: &ClassCaps, old: &ClassCaps| {
            new.memory_bytes <= old.memory_bytes
                && new.processes <= old.processes
                && new.tasks <= old.tasks
                && match (new.cpu_percent, old.cpu_percent) {
                    (_, None) => true,
                    (None, Some(_)) => false,
                    (Some(new), Some(old)) => new <= old,
                }
        };
        let group = |new: &GroupCaps, old: &GroupCaps| {
            new.memory_bytes <= old.memory_bytes
                && new.processes <= old.processes
                && new.tasks <= old.tasks
        };
        // A named entry is judged against the one it replaces: its own earlier value, else its
        // class's.
        let named = |new: &BTreeMap<String, ClassCaps>,
                     old: &BTreeMap<String, ClassCaps>,
                     fallback: &ClassCaps| {
            new.iter()
                .all(|(name, caps)| class(caps, old.get(name).unwrap_or(fallback)))
        };
        self.mode >= base.mode
            && self.models_mode >= base.models_mode
            && self.models_margin_mb >= base.models_margin_mb
            && class(&self.commands, &base.commands)
            && class(&self.mcp, &base.mcp)
            && class(&self.hooks, &base.hooks)
            && class(&self.browser, &base.browser)
            && class(&self.internal, &base.internal)
            && group(&self.session, &base.session)
            && group(&self.total, &base.total)
            && (self.watchdog_enabled || !base.watchdog_enabled)
            && self.reserve_bytes >= base.reserve_bytes
            && named(&self.servers, &base.servers, &base.mcp)
            && named(&self.environments, &base.environments, &base.commands)
    }

    /// What `self` raises compared with `old`, one line each: a cap that went up (or lost its
    /// CPU cap), a lowered reserve, the watchdog turned off, and any change of mode. Empty when
    /// nothing was raised.
    #[must_use]
    pub fn raised_over(&self, old: &Effective) -> Vec<String> {
        let mut raised = Vec::new();
        if self.mode != old.mode {
            raised.push(format!(
                "limits.mode: {} -> {}",
                old.mode.as_str(),
                self.mode.as_str()
            ));
        }
        if self.models_mode < old.models_mode {
            raised.push(format!(
                "limits.models.mode: {} -> {}",
                old.models_mode.as_str(),
                self.models_mode.as_str()
            ));
        }
        raise(&mut raised, "commands", &self.commands, &old.commands);
        raise(&mut raised, "mcp", &self.mcp, &old.mcp);
        raise(&mut raised, "hooks", &self.hooks, &old.hooks);
        raise(&mut raised, "browser", &self.browser, &old.browser);
        raise(&mut raised, "internal", &self.internal, &old.internal);
        for (name, caps) in &self.servers {
            raise(
                &mut raised,
                &format!("mcp server {name}"),
                caps,
                old.servers.get(name).unwrap_or(&old.mcp),
            );
        }
        for (id, caps) in &self.environments {
            raise(
                &mut raised,
                &format!("environment {id} commands"),
                caps,
                old.environments.get(id).unwrap_or(&old.commands),
            );
        }
        for (name, new, old) in [
            ("session", &self.session, &old.session),
            ("total", &self.total, &old.total),
        ] {
            if new.memory_bytes > old.memory_bytes {
                raised.push(format!(
                    "{name} memory: {} -> {}",
                    size(old.memory_bytes),
                    size(new.memory_bytes)
                ));
            }
            if new.processes > old.processes {
                raised.push(format!(
                    "{name} processes: {} -> {}",
                    old.processes, new.processes
                ));
            }
        }
        if old.watchdog_enabled && !self.watchdog_enabled {
            raised.push("limits.watchdog.enabled: true -> false".to_owned());
        }
        if self.reserve_bytes < old.reserve_bytes {
            raised.push(format!(
                "watchdog reserve: {} -> {}",
                size(old.reserve_bytes),
                size(self.reserve_bytes)
            ));
        }
        raised
    }
}

/// Appends a line to `raised` for each cap `new` raises over `old`.
fn raise(raised: &mut Vec<String>, name: &str, new: &ClassCaps, old: &ClassCaps) {
    if new.memory_bytes > old.memory_bytes {
        raised.push(format!(
            "{name} memory: {} -> {}",
            size(old.memory_bytes),
            size(new.memory_bytes)
        ));
    }
    if new.processes > old.processes {
        raised.push(format!(
            "{name} processes: {} -> {}",
            old.processes, new.processes
        ));
    }
    match (new.cpu_percent, old.cpu_percent) {
        (None, Some(old)) => raised.push(format!("{name} cpu: {old}% -> no cap")),
        (Some(new), Some(old)) if new > old => {
            raised.push(format!("{name} cpu: {old}% -> {new}%"));
        }
        _ => {}
    }
}

/// One `limits.<key> = <value>` line for each leaf of `table`.
pub(crate) fn leaves(table: &Table) -> Vec<String> {
    let mut out = Vec::new();
    flatten(table, &mut Vec::new(), &mut out);
    out.into_iter()
        .map(|(path, value)| format!("limits.{} = {value}", path.join(".")))
        .collect()
}

/// What a running daemon reports about its caps: the file `imperium limits status` reads
/// (`<data>/limits-status.json`, written at start and whenever the settings change).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitsStatus {
    pub pid: u32,
    /// `cgroup`, `rlimit + poll`, `job` or `poll`.
    pub mechanism: String,
    /// Linux: the delegated subtree the units live under.
    pub root: Option<String>,
    /// How the subtree was found: `delegated`, `scope <name>` or `IMPERIUM_CGROUP_ROOT`.
    pub via: Option<String>,
    /// Why the steps before the one used were not.
    pub reasons: Vec<String>,
    pub ram_bytes: u64,
    pub started_unix_ms: u64,
    /// Caps this mechanism cannot enforce.
    pub not_enforced: Vec<String>,
    pub effective: Effective,
}

/// Where the daemon writes [`LimitsStatus`], under the data folder.
#[must_use]
pub fn status_file(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("limits-status.json")
}

impl LimitsStatus {
    /// The report `imperium limits status` prints.
    #[must_use]
    pub fn render(&self, running: bool) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "daemon {} (pid {})",
            if running {
                "running"
            } else {
                "not running; last start"
            },
            self.pid
        );
        let _ = writeln!(out, "mechanism: {}", self.mechanism);
        if let Some(root) = &self.root {
            let _ = writeln!(
                out,
                "cgroup root: {root} ({})",
                self.via.as_deref().unwrap_or("unknown")
            );
        }
        for reason in &self.reasons {
            let _ = writeln!(out, "  not used: {reason}");
        }
        for gap in &self.not_enforced {
            let _ = writeln!(out, "not enforced on this host: {gap}");
        }
        let e = &self.effective;
        let _ = writeln!(
            out,
            "mode: {} (models: {})",
            e.mode.as_str(),
            e.models_mode.as_str()
        );
        let _ = writeln!(out, "memory of this machine: {}", size(self.ram_bytes));
        let class = |name: &str, caps: &ClassCaps| {
            format!(
                "{name:<10} memory {:>9}  processes {:>5}  tasks {:>6}  cpu {}
",
                size(caps.memory_bytes),
                caps.processes,
                caps.tasks,
                caps.cpu_percent
                    .map_or("no cap".to_owned(), |p| format!("{p}%"))
            )
        };
        out.push_str(&class("commands", &e.commands));
        out.push_str(&class("mcp", &e.mcp));
        out.push_str(&class("hooks", &e.hooks));
        out.push_str(&class("browser", &e.browser));
        out.push_str(&class("internal", &e.internal));
        for (name, caps) in &e.servers {
            out.push_str(&class(&format!("mcp:{name}"), caps));
        }
        for (id, caps) in &e.environments {
            out.push_str(&class(&format!("env:{id}"), caps));
        }
        let _ = writeln!(
            out,
            "session    memory {:>9}  processes {:>5}  tasks {:>6}",
            size(e.session.memory_bytes),
            e.session.processes,
            e.session.tasks
        );
        let _ = writeln!(
            out,
            "total      memory {:>9}  processes {:>5}  tasks {:>6}",
            size(e.total.memory_bytes),
            e.total.processes,
            e.total.tasks
        );
        let _ = writeln!(
            out,
            "watchdog   {} (reserve {})",
            if e.watchdog_enabled { "on" } else { "off" },
            size(e.reserve_bytes)
        );
        out
    }
}

/// A byte count as `16.0 GiB` or `512 MiB`.
#[must_use]
pub fn size(bytes: u64) -> String {
    if bytes >= GIB {
        #[allow(clippy::cast_precision_loss)]
        let gib = bytes as f64 / GIB as f64;
        format!("{gib:.1} GiB")
    } else {
        format!("{} MiB", bytes / MIB)
    }
}

/// Every leaf of `table` as its key path and value.
fn flatten(table: &Table, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, Value)>) {
    for (key, value) in table {
        path.push(key.clone());
        match value {
            Value::Table(inner) => flatten(inner, path, out),
            leaf => out.push((path.clone(), leaf.clone())),
        }
        path.pop();
    }
}

fn set_path(table: &mut Table, path: &[String], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut table = table;
    for key in parents {
        let entry = table
            .entry(key.clone())
            .or_insert_with(|| Value::Table(Table::new()));
        if !entry.is_table() {
            *entry = Value::Table(Table::new());
        }
        let Value::Table(inner) = entry else {
            return;
        };
        table = inner;
    }
    table.insert(last.clone(), value);
}

fn merge(target: &mut Table, incoming: Table) {
    for (key, value) in incoming {
        match (target.get_mut(&key), value) {
            (Some(Value::Table(existing)), Value::Table(incoming)) => merge(existing, incoming),
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
}

/// The machine's physical memory in bytes, read once (the `[hardware]` override is applied by the
/// caller). Zero when it cannot be read, which makes every `auto` cap its floor.
#[must_use]
pub fn physical_memory() -> u64 {
    static RAM: OnceLock<u64> = OnceLock::new();
    *RAM.get_or_init(|| total_memory_of(sysinfo::System::new()))
}

/// The total memory of `system`, or the unreadable value of [`physical_memory`] when the system
/// could not be opened.
fn total_memory_of(system: Result<sysinfo::System, sysinfo::Error>) -> u64 {
    system.map_or(0, |mut system| {
        system.refresh_memory();
        system.total_memory()
    })
}

/// The memory the settings are resolved against: the `[hardware] ram_mb` override, else the
/// machine's own.
#[must_use]
pub fn ram_for(hardware_ram_mb: Option<u64>) -> u64 {
    hardware_ram_mb.map_or_else(physical_memory, mib)
}

/// `IMPERIUM_LIMITS__*` variables may only lower a value: each leaf of `layers`' `limits` tables
/// that comes from an environment variable and is wider than `base` (the user's own layers) is
/// dropped, and listed in `warnings`.
pub(crate) fn narrow_environment(
    base: &LimitsSettings,
    ram_bytes: u64,
    layer: &mut Table,
    variable: &str,
    warnings: &mut Vec<String>,
) {
    let Some(Value::Table(requested)) = layer.get("limits") else {
        return;
    };
    let (accepted, refused) = base.narrow(requested, ram_bytes);
    for line in refused {
        warnings.push(format!("environment variable {variable}: {line}"));
    }
    if accepted.is_empty() {
        layer.remove("limits");
    } else {
        layer.insert("limits".to_owned(), Value::Table(accepted));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAM_64: u64 = 64 * GIB;

    fn parse(text: &str) -> LimitsSettings {
        let table: Table = text.parse().unwrap();
        match table.get("limits") {
            Some(limits) => limits.clone().try_into().unwrap(),
            None => LimitsSettings::default(),
        }
    }

    #[test]
    fn a_system_that_cannot_be_opened_still_leaves_every_auto_cap_its_floor() {
        let ram = total_memory_of(Err(sysinfo::Error::Unsupported));
        assert_eq!(ram, 0, "the value for memory that cannot be read");
        let effective = LimitsSettings::default().effective(ram);
        assert_eq!(effective.commands.memory_bytes, 2 * GIB);
        assert_eq!(effective.session.memory_bytes, 2 * GIB);
        assert_eq!(effective.total.memory_bytes, 2 * GIB);
    }

    #[test]
    fn little_memory_never_makes_a_group_cap_smaller_than_one_command_s() {
        for ram in [GIB, 2 * GIB, 4 * GIB] {
            let effective = LimitsSettings::default().effective(ram);
            assert!(effective.session.memory_bytes >= effective.commands.memory_bytes);
            assert!(effective.total.memory_bytes >= effective.commands.memory_bytes);
        }
    }

    #[test]
    fn derived_memory_caps_are_whole_mib_whatever_the_machine_s_memory() {
        // 9 710 MiB and 4 099 bytes, as a runner reports it: not a whole MiB, so the kernel
        // would round a cap derived from it to a page and read back a different number.
        let effective = LimitsSettings::default().effective(9_710 * MIB + 4_099);
        for bytes in [
            effective.commands.memory_bytes,
            effective.session.memory_bytes,
            effective.total.memory_bytes,
        ] {
            assert_eq!(bytes % MIB, 0, "{bytes} is not a whole MiB");
        }
        assert!(effective.total.memory_bytes > 0);
    }

    #[test]
    fn defaults_follow_the_machine_s_memory() {
        let big = LimitsSettings::default().effective(RAM_64);
        assert_eq!(big.commands.memory_bytes, 16 * GIB);
        assert_eq!(big.commands.processes, 1024);
        assert_eq!(big.commands.tasks, 16_384);
        assert_eq!(big.mcp.memory_bytes, 2 * GIB);
        assert_eq!(big.mcp.tasks, 4096);
        assert_eq!(big.hooks.tasks, 1024);
        assert_eq!(big.browser.tasks, 4096);
        assert_eq!(big.internal.tasks, 1024);
        assert_eq!(big.session.memory_bytes, 32 * GIB);
        assert_eq!(big.session.tasks, 32_768);
        // 8% of 64 GiB, and 75% of RAM less that.
        assert_eq!(big.reserve_bytes, 64 * GIB / 100 * 8);
        assert_eq!(
            big.total.memory_bytes,
            (48 * GIB - big.reserve_bytes) / MIB * MIB
        );
        assert_eq!(big.mode, LimitMode::Enforce);
        assert_eq!(big.models_mode, LimitMode::Warn);
        assert!(big.watchdog_enabled);
        // A quarter of RAM, between 2 and 16 GiB: 4 GiB of RAM still gets 2 GiB.
        let small = LimitsSettings::default().effective(4 * GIB);
        assert_eq!(small.commands.memory_bytes, 2 * GIB);
        let mid = LimitsSettings::default().effective(24 * GIB);
        assert_eq!(mid.commands.memory_bytes, 6 * GIB);
        assert_eq!(
            mid.reserve_bytes,
            2 * GIB,
            "8% of 24 GiB is under the floor"
        );
        assert_eq!(
            LimitsSettings::default().effective(8 * GIB).reserve_bytes,
            2 * GIB
        );
        assert_eq!(
            LimitsSettings::default()
                .effective(512 * GIB)
                .session
                .memory_bytes,
            48 * GIB
        );
    }

    #[test]
    fn numbers_replace_auto_and_move_the_task_cap_with_them() {
        let settings = parse(
            "[limits]\ncommands.memory_mb = 4096\ncommands.processes = 100\n\
             mcp.servers.playwright.memory_mb = 4096\n\
             environments.abc.commands.memory_mb = 32768\n",
        );
        let effective = settings.effective(RAM_64);
        assert_eq!(effective.commands.memory_bytes, 4 * GIB);
        assert_eq!(effective.commands.processes, 100);
        assert_eq!(effective.commands.tasks, 1600);
        assert_eq!(effective.servers["playwright"].memory_bytes, 4 * GIB);
        assert_eq!(effective.servers["playwright"].processes, 256);
        assert_eq!(effective.environments["abc"].memory_bytes, 32 * GIB);
        // A text "auto" and a text number are accepted where a number is.
        let text = parse("[limits]\ncommands.memory_mb = \"auto\"\nmcp.memory_mb = \"3072\"\n");
        assert_eq!(text.commands.memory_mb, Cap::Auto);
        assert_eq!(text.mcp.memory_mb, Cap::Value(3072));
    }

    #[test]
    fn values_below_the_floors_are_refused() {
        for bad in [
            "commands.memory_mb = 32",
            "commands.processes = 2",
            "mcp.cpu_percent = 3",
            "total.memory_mb = 1",
            "watchdog.reserve_mb = 10",
            "mcp.servers.x.memory_mb = 8",
        ] {
            let settings = parse(&format!("[limits]\n{bad}\n"));
            assert!(settings.validate().is_err(), "{bad}");
        }
        assert!(
            parse("[limits]\ncommands.cpu_percent = 0\nmode = \"off\"\n")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn a_source_that_may_only_narrow_cannot_raise_or_weaken() {
        let user = parse("[limits]\ncommands.memory_mb = 8192\nmcp.memory_mb = 1024\n");
        let asked: Table = r#"
            [limits]
            commands.memory_mb = 4096
            mcp.memory_mb = 4096
            hooks.cpu_percent = 50
            mode = "off"
            watchdog.enabled = false
            watchdog.reserve_mb = 100
            session.memory_mb = 1000000
            mcp.servers.pw.memory_mb = 8000
        "#
        .parse()
        .unwrap();
        let Value::Table(limits) = asked["limits"].clone() else {
            panic!()
        };
        let (accepted, refused) = user.narrow(&limits, RAM_64);
        let after = user.with(&accepted);
        assert_eq!(after.commands.memory_mb, Cap::Value(4096), "lower is taken");
        assert_eq!(after.hooks.cpu_percent, 50, "a CPU cap is taken");
        assert_eq!(after.mcp.memory_mb, Cap::Value(1024), "higher is refused");
        assert_eq!(after.mode, LimitMode::Enforce, "mode cannot move away");
        assert!(after.watchdog.enabled);
        assert_eq!(after.watchdog.reserve_mb, Cap::Auto);
        assert_eq!(after.session.memory_mb, Cap::Auto);
        assert!(
            after.mcp.servers.is_empty(),
            "8000 MiB is above the 1024 class cap"
        );
        assert_eq!(refused.len(), 6, "{refused:?}");
        // A move towards `enforce` is fine from a user who runs warn.
        let warn = parse("[limits]\nmode = \"warn\"\n");
        let (accepted, refused) =
            warn.narrow(&"mode = \"enforce\"".parse::<Table>().unwrap(), RAM_64);
        assert!(refused.is_empty());
        assert_eq!(warn.with(&accepted).mode, LimitMode::Enforce);
    }

    #[test]
    fn auto_and_a_number_compare_by_what_they_come_to() {
        // On a 64 GiB machine `auto` is 16 GiB, so 20000 MiB is wider and 16384 is equal.
        let base = LimitsSettings::default();
        for (value, taken) in [("16384", true), ("20000", false), ("2048", true)] {
            let requested: Table = format!("commands.memory_mb = {value}").parse().unwrap();
            let (accepted, _) = base.narrow(&requested, RAM_64);
            assert_eq!(!accepted.is_empty(), taken, "{value}");
        }
        // The same 8192 on a 16 GiB machine (auto is 4 GiB) is wider.
        let requested: Table = "commands.memory_mb = 8192".parse().unwrap();
        assert!(base.narrow(&requested, 16 * GIB).0.is_empty());
        assert!(!base.narrow(&requested, RAM_64).0.is_empty());
    }

    #[test]
    fn a_raise_is_named_and_a_lowering_is_not() {
        let old =
            parse("[limits]\ncommands.memory_mb = 4096\nmcp.cpu_percent = 25\n").effective(RAM_64);
        assert!(old.raised_over(&old).is_empty());
        let lower =
            parse("[limits]\ncommands.memory_mb = 2048\nmcp.cpu_percent = 10\n").effective(RAM_64);
        assert!(lower.raised_over(&old).is_empty());
        let higher = parse(
            "[limits]\ncommands.memory_mb = 8192\nmode = \"off\"\nwatchdog.enabled = false\n",
        )
        .effective(RAM_64);
        let raised = higher.raised_over(&old);
        assert!(
            raised
                .iter()
                .any(|line| line.contains("commands memory: 4.0 GiB -> 8.0 GiB"))
        );
        assert!(
            raised
                .iter()
                .any(|line| line.contains("limits.mode: enforce -> off"))
        );
        assert!(raised.iter().any(|line| line.contains("watchdog.enabled")));
        assert!(
            raised
                .iter()
                .any(|line| line.contains("mcp cpu: 25% -> no cap"))
        );
    }

    #[test]
    fn environment_variables_can_only_lower_a_cap() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[limits]
commands.memory_mb = 4096
",
        )
        .unwrap();
        let env = [
            ("IMPERIUM_LIMITS__COMMANDS__MEMORY_MB", "1024"),
            ("IMPERIUM_LIMITS__MCP__MEMORY_MB", "999999"),
            ("IMPERIUM_LIMITS__MODE", "off"),
            ("IMPERIUM_LIMITS__MCP__SERVERS__PW__MEMORY_MB", "512"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
        let config = crate::load(&paths, None, env).unwrap();
        let limits = config.settings().unwrap().limits;
        assert_eq!(limits.commands.memory_mb, Cap::Value(1024));
        assert_eq!(limits.mcp.memory_mb, Cap::Auto, "a higher value is ignored");
        assert_eq!(limits.mode, LimitMode::Enforce);
        assert_eq!(limits.mcp.servers["pw"].memory_mb, Some(512));
        let warnings = config.warnings().join(
            "
",
        );
        assert!(
            warnings.contains("IMPERIUM_LIMITS__MCP__MEMORY_MB"),
            "{warnings}"
        );
        assert!(warnings.contains("IMPERIUM_LIMITS__MODE"), "{warnings}");
        assert!(
            !warnings.contains("IMPERIUM_LIMITS__COMMANDS"),
            "{warnings}"
        );
    }

    #[test]
    fn the_user_s_own_file_and_set_can_raise_a_cap_and_a_floor_holds() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::Paths::under(dir.path());
        let set = |key: &str, value: serde_json::Value| {
            crate::set_user_setting(&paths, key, &value, std::iter::empty())
        };
        set("limits.commands.memory_mb", serde_json::json!(65536)).unwrap();
        set("limits.mcp.processes", serde_json::json!("auto")).unwrap();
        set("limits.mode", serde_json::json!("warn")).unwrap();
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("memory_mb = 65536"), "{text}");
        assert!(text.contains("processes = \"auto\""), "{text}");
        assert!(set("limits.commands.memory_mb", serde_json::json!(8)).is_err());
        assert!(set("limits.commands.processes", serde_json::json!(2)).is_err());
        assert!(set("limits.mode", serde_json::json!("sometimes")).is_err());
        let after = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert_eq!(after, text, "a refused value leaves the file as it was");
    }

    #[test]
    fn an_environment_variable_may_only_lower_the_memory_the_caps_are_a_share_of() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[hardware]
ram_mb = 16384
",
        )
        .unwrap();
        let load = |value: &str| {
            crate::load(
                &paths,
                None,
                [("IMPERIUM_HARDWARE__RAM_MB".to_owned(), value.to_owned())],
            )
            .unwrap()
        };
        let higher = load("1048576");
        assert_eq!(higher.settings().unwrap().hardware.ram_mb, Some(16384));
        assert!(
            higher
                .warnings()
                .join(
                    "
"
                )
                .contains("IMPERIUM_HARDWARE__RAM_MB")
        );
        assert_eq!(load("8192").settings().unwrap().hardware.ram_mb, Some(8192));
    }
}
