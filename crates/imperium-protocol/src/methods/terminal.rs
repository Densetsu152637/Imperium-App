//! `terminal.*`: the desktop app's terminals.
//!
//! Every method is answered only to the installed desktop app on the local socket;
//! anyone else, a paired phone included, gets `-32005`. Terminal bytes are base64. Output and
//! changes go only to connections attached to the terminal, never to other clients.

use super::*;

method!(
    /// `terminal.open`: starts a terminal in the session's working folder; the caller is attached.
    pub TerminalOpen("terminal.open"): TerminalOpenParams => TerminalInfo
);

wire!(
    pub struct TerminalOpenParams {
        pub session_id: String,
        /// Clamped to 1 to 1000.
        pub cols: u16,
        /// Clamped to 1 to 500.
        pub rows: u16,
    }
);

method!(
    /// `terminal.list`: a session's terminals, oldest first.
    pub TerminalList("terminal.list"): TerminalListParams => TerminalListResult
);

wire!(
    pub struct TerminalListParams {
        pub session_id: String,
    }
);

wire!(
    pub struct TerminalListResult {
        pub terminals: Vec<TerminalInfo>,
    }
);

method!(
    /// `terminal.attach`: the output kept from `since` (all of it when absent), and the caller is
    /// attached; later output arrives as `terminal.output`.
    pub TerminalAttach("terminal.attach"): TerminalAttachParams => TerminalAttachResult
);

wire!(
    pub struct TerminalAttachParams {
        pub terminal_id: String,
        /// The `seq` to replay from: the end of what the caller already has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub since: Option<u64>,
    }
);

wire!(
    pub struct TerminalAttachResult {
        pub info: TerminalInfo,
        /// The kept output from `seq` on, base64.
        pub replay: String,
        /// The `seq` of the first byte of `replay`.
        #[ts(type = "number")]
        pub seq: u64,
        /// Output from `since` was dropped from the 1 MiB ring before `seq`.
        pub truncated: bool,
    }
);

method!(
    /// `terminal.detach`: the caller stops receiving the terminal's output; the terminal keeps
    /// running (an hour with nothing attached ends it).
    pub TerminalDetach("terminal.detach"): TerminalRef => Accepted
);

method!(
    /// `terminal.close`: ends the terminal's processes and removes it.
    pub TerminalClose("terminal.close"): TerminalRef => Accepted
);

wire!(
    pub struct TerminalRef {
        pub terminal_id: String,
    }
);

method!(
    /// `terminal.input`: keystrokes for the shell.
    pub TerminalInput("terminal.input"): TerminalInputParams => Accepted
);

wire!(
    pub struct TerminalInputParams {
        pub terminal_id: String,
        /// The bytes, base64; at most 64 KiB once decoded.
        pub data: String,
    }
);

method!(
    /// `terminal.resize`: the terminal's new size, clamped; the last resize wins.
    pub TerminalResize("terminal.resize"): TerminalResizeParams => Accepted
);

wire!(
    pub struct TerminalResizeParams {
        pub terminal_id: String,
        pub cols: u16,
        pub rows: u16,
    }
);

wire_copy!(
    /// Whether a terminal's shell still runs.
    #[serde(rename_all = "snake_case")]
    pub enum TerminalState {
        Running,
        Exited,
    }
);

wire!(
    /// One terminal.
    pub struct TerminalInfo {
        pub terminal_id: String,
        pub session_id: String,
        /// The shell's name, until the terminal sets a title of its own.
        pub title: String,
        pub cwd: String,
        pub shell: String,
        pub cols: u16,
        pub rows: u16,
        pub state: TerminalState,
        /// How the shell exited, once it has.
        pub exit_code: Option<u32>,
        /// When it was opened, in Unix milliseconds.
        #[ts(type = "number")]
        pub created_at: u64,
    }
);

/// Notification of output, to the connections attached to the terminal only: `seq` and `data`,
/// or `lagged` when the connection fell more than 1 MiB behind (it re-attaches with `since`).
pub const TERMINAL_OUTPUT: &str = "terminal.output";

wire!(
    pub struct TerminalOutputParams {
        pub terminal_id: String,
        /// The `seq` (running byte offset) of the first byte of `data`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub seq: Option<u64>,
        /// The bytes, base64.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub data: Option<String>,
        /// Output was dropped for this connection: nothing more comes until it attaches again.
        #[serde(default)]
        pub lagged: bool,
    }
);

/// Notification that a terminal changed (its shell exited), to its attached connections only.
pub const TERMINAL_CHANGED: &str = "terminal.changed";

wire!(
    pub struct TerminalChangedParams {
        pub info: TerminalInfo,
    }
);
