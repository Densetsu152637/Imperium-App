use super::*;

method!(
    /// `system.handshake`: must be the first call on every connection.
    pub Handshake("system.handshake"): HandshakeParams => HandshakeResult
);

method!(
    /// `system.ping`: a liveness check.
    pub Ping("system.ping"): PingParams => PingResult
);

method!(
    /// `system.shutdown`: stops the daemon gracefully. It replies first, then stops serving; clients
    /// see their connection close.
    pub Shutdown("system.shutdown"): ShutdownParams => ShutdownResult
);

wire_default!(
    pub struct ShutdownParams {}
);

wire!(
    pub struct ShutdownResult {
        /// The daemon's process id, so a caller can wait for it to exit.
        pub pid: u32,
    }
);

method!(
    /// `system.lease`: registers the calling process as a user of the daemon for as long as this
    /// connection stays open. A daemon started by a client exits when no connection holds a lease
    /// and no work keeps it up (see `system.lifetime`), so every client that wants the daemon to
    /// stay holds one; a daemon started on its own never exits for want of leases. The lease ends
    /// when the connection closes, or when the process named by `pid` is gone.
    pub SystemLease("system.lease"): SystemLeaseParams => SystemLeaseResult
);

wire_copy!(
    /// What kind of client holds a lease on the daemon.
    #[serde(rename_all = "snake_case")]
    pub enum LeaseKind {
        /// An `imperium` command.
        Cli,
        /// The desktop app.
        Desktop,
        /// A bridge or integration, such as `imperium mcp-serve`.
        Tool,
    }
);

wire!(
    pub struct SystemLeaseParams {
        pub kind: LeaseKind,
        /// The client's process id on the daemon's machine; absent for a client elsewhere.
        pub pid: Option<u32>,
        /// What the client is doing, such as `imperium chat`.
        pub label: String,
    }
);

wire!(
    pub struct SystemLeaseResult {
        pub id: String,
    }
);

method!(
    /// `system.lifetime`: how long the daemon stays up, who holds it open, and what work does.
    /// With `persistent` it also chooses whether the daemon exits when idle (`false`) or runs until
    /// it is stopped (`true`); a daemon that has already decided to exit stays decided.
    pub SystemLifetime("system.lifetime"): SystemLifetimeParams => LifetimeStatus
);

wire_default!(
    pub struct SystemLifetimeParams {
        pub persistent: Option<bool>,
    }
);

wire_copy!(
    /// Whether the daemon exits when nothing uses it.
    #[serde(rename_all = "snake_case")]
    pub enum LifetimeMode {
        /// Exits after a grace period with no lease and no work.
        Shared,
        /// Runs until it is told to stop.
        Persistent,
    }
);

wire_copy!(
    /// The kinds of background work that keep the daemon up.
    #[serde(rename_all = "snake_case")]
    pub enum WorkKind {
        /// A turn is running (or waiting for a quiet machine).
        Turn,
        /// An enabled schedule has a run to come, or is running.
        Schedule,
        /// A persistent agent has initiative on.
        Initiative,
        /// GitHub auto-fix or a watched pull request.
        Github,
        /// A long job: a model download, a benchmark, a runtime install or update, a folder move.
        Job,
        /// A request waiting for a paired phone that may approve it.
        Approval,
    }
);

wire!(
    /// A client holding the daemon open, as `system.lifetime` lists it.
    pub struct LeaseInfo {
        pub id: String,
        pub kind: LeaseKind,
        pub pid: Option<u32>,
        pub label: String,
        /// How long the lease has been held.
        #[ts(type = "number")]
        pub held_ms: u64,
    }
);

wire!(
    /// One kind of work holding the daemon up.
    pub struct WorkInfo {
        pub kind: WorkKind,
        pub count: u32,
        pub detail: String,
    }
);

wire!(
    /// What `system.lifetime` reports.
    pub struct LifetimeStatus {
        pub mode: LifetimeMode,
        /// How long a shared daemon waits with no lease and no work before it exits.
        #[ts(type = "number")]
        pub grace_ms: u64,
        pub leases: Vec<LeaseInfo>,
        pub work: Vec<WorkInfo>,
        /// How long the daemon has had no lease and no work; absent while it has either.
        #[ts(type = "number | null")]
        pub idle_ms: Option<u64>,
        /// How long until a shared daemon exits; absent while it has a lease or work.
        #[ts(type = "number | null")]
        pub exits_in_ms: Option<u64>,
        /// The daemon has decided to exit and takes no more leases.
        pub exiting: bool,
    }
);

wire!(
    /// Names and versions a program, such as the CLI or the daemon.
    pub struct Peer {
        pub name: String,
        pub version: String,
    }
);

wire!(
    pub struct HandshakeParams {
        pub client: Peer,
        pub protocol: ProtocolVersion,
    }
);

wire!(
    pub struct HandshakeResult {
        pub daemon: Peer,
        /// Set while secrets are in the file fallback; the text to show.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub secrets_fallback: Option<String>,
        pub protocol: ProtocolVersion,
        /// The daemon runs as a server (`daemon.server`): the desktop-only features are refused
        /// with `-32010`, so a client hides their controls. False from a daemon before 0.66.
        #[serde(default)]
        pub server: bool,
    }
);

wire_default!(
    pub struct PingParams {}
);

wire!(
    pub struct PingResult {
        /// Milliseconds since the daemon started.
        #[ts(type = "number")]
        pub uptime_ms: u64,
    }
);

method!(
    /// `daemon.autostart_get`: whether the daemon starts at login. Added in protocol 0.131.
    pub DaemonAutostartGet("daemon.autostart_get"): DaemonAutostartGetParams => DaemonAutostart
);

wire_default!(
    /// No parameters.
    pub struct DaemonAutostartGetParams {}
);

method!(
    /// `daemon.autostart_set`: turns start at login on or off; only the user may. Added in protocol 0.131.
    pub DaemonAutostartSet("daemon.autostart_set"): DaemonAutostartSetParams => DaemonAutostart
);

wire_default!(
    /// The wanted state.
    pub struct DaemonAutostartSetParams {
        pub enabled: bool,
    }
);

wire_default!(
    /// Start at login.
    pub struct DaemonAutostart {
        /// It starts at login.
        #[serde(default)]
        pub enabled: bool,
        /// This system can be set up to.
        #[serde(default)]
        pub supported: bool,
    }
);

method!(
    /// `system.handoff`: write the snapshot an update restores from, before the daemon stops. The
    /// user's own call.
    pub SystemHandoff("system.handoff"): SystemHandoffParams => SystemHandoffResult
);

wire_default!(
    pub struct SystemHandoffParams {}
);

wire!(
    pub struct SystemHandoffResult {
        /// Where the snapshot was written.
        pub snapshot: String,
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handshake_says_server_and_an_older_daemon_reads_as_not_one() {
        let answer = HandshakeResult {
            daemon: Peer {
                name: "imperium-core".into(),
                version: "0".into(),
            },
            protocol: crate::PROTOCOL_VERSION,
            server: true,
            secrets_fallback: None,
        };
        let value = serde_json::to_value(&answer).unwrap();
        assert_eq!(value["server"], true);
        let older: HandshakeResult = serde_json::from_value(serde_json::json!({
            "daemon": {"name": "imperium-core", "version": "0"},
            "protocol": {"major": 0, "minor": 63}
        }))
        .unwrap();
        assert!(!older.server);
    }
}
