//! The daemon's saved resource-cap status and its terminal representation.

use super::{ClassCaps, Effective, GIB, LimitMode, MIB};
use serde::{Deserialize, Serialize};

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
    /// Why the daemon has no cap units at all, when it could not set them up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_error: Option<String>,
    pub effective: Effective,
}

/// Where the daemon writes [`LimitsStatus`], under the data folder.
#[must_use]
pub fn status_file(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("limits-status.json")
}

/// What a daemon that could not set up its cap units does with the processes it starts.
#[must_use]
pub fn without_units(mode: LimitMode) -> &'static str {
    match mode {
        LimitMode::Enforce => {
            "stdio MCP servers and the browser are refused, because limits.mode is \"enforce\"; \
             commands, hooks and daemon tools run without caps"
        }
        LimitMode::Warn | LimitMode::Off => {
            "commands, hooks, daemon tools, stdio MCP servers and the browser run without caps"
        }
    }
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
        if let Some(error) = &self.setup_error {
            let _ = writeln!(
                out,
                "resource caps could not be set up: {error}\n  {}",
                without_units(e.mode)
            );
        }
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
