//! The snapshot an update restores from (`system.handoff`).
//!
//! Sessions, schedules, agents, conversations and cut-off turns are already on disk and are taken
//! up by the ordinary restart. The snapshot records what was running, so that the next daemon can
//! load sessions the restart would leave out, tell them what was lost, and be checked against it.
//! It holds ids, names and counts only: no prompts, command lines, approvals or tokens.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_protocol::methods::{LeaseKind, WorkInfo};
use serde::{Deserialize, Serialize};

use crate::DaemonState;

const VERSION: u32 = 1;
/// A snapshot older than this belongs to an update that never restarted the daemon.
const FRESH_FOR: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub version: u32,
    pub written_ms: u64,
    pub sessions: Vec<SessionState>,
    /// What the daemon was doing by itself: turns, schedules, persistent agents, responders.
    pub work: Vec<WorkInfo>,
    /// Outside MCP clients and bridges, which have to reconnect by themselves.
    pub mcp_clients: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SessionState {
    pub session_id: String,
    pub status: String,
    /// A permission request or a question was open. It is asked again, never taken as granted.
    pub waiting_for_you: bool,
    /// Residency hint: the model is loaded again, and a lost KV cache is rebuilt.
    pub model: Option<String>,
    pub lost_background_commands: usize,
    pub lost_terminals: usize,
}

fn path_in(data_dir: &Path) -> PathBuf {
    data_dir.join("handoff.json")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or_default()
}

/// Written beside `path`, readable by the owner only, and renamed over it.
fn write(path: &Path, snapshot: &Snapshot) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(snapshot)?;
    let new = path.with_extension("json.new");
    crate::endpoint::write_private(&new, &json)?;
    std::fs::rename(&new, path)
}

/// The snapshot at `path`, if it can be read, is of this version and is fresh.
fn read(path: &Path, now: u64) -> Option<Snapshot> {
    let snapshot: Snapshot = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let age = now.saturating_sub(snapshot.written_ms);
    (snapshot.version == VERSION && u128::from(age) <= FRESH_FOR.as_millis()).then_some(snapshot)
}

/// What a session is told of what the restart ended.
fn lost_note(session: &SessionState) -> Option<String> {
    let (commands, terminals) = (session.lost_background_commands, session.lost_terminals);
    (commands + terminals > 0).then(|| {
        format!(
            "The daemon restarted for an update. {commands} background command(s) and \
             {terminals} terminal(s) of this session ended and were not started again."
        )
    })
}

impl DaemonState {
    /// Writes the snapshot and returns where it is.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn write_handoff(&self) -> std::io::Result<PathBuf> {
        let sessions = self
            .sessions()
            .iter()
            .map(|session| SessionState {
                session_id: session.id().to_string(),
                status: format!("{:?}", session.status().0),
                waiting_for_you: session.is_asking(),
                model: session.model(),
                lost_background_commands: session.workspace().processes().running(),
                lost_terminals: self.terminals().list(session.id()).len(),
            })
            .collect();
        let mcp_clients = self
            .lifetime_status()
            .leases
            .into_iter()
            .filter(|lease| lease.kind == LeaseKind::Tool)
            .map(|lease| lease.label)
            .collect();
        let snapshot = Snapshot {
            version: VERSION,
            written_ms: now_ms(),
            sessions,
            work: self.work_references(),
            mcp_clients,
        };
        let path = path_in(self.data_dir());
        write(&path, &snapshot)?;
        Ok(path)
    }

    /// Loads the sessions of a snapshot that the restart did not, tells them what was lost and
    /// deletes the snapshot. Call after sessions were resumed and agents started. A session that
    /// cannot be loaded keeps the file, for the user to see. Cut-off turns are taken up by the
    /// ordinary restart: there is no second resume path here.
    pub fn restore_handoff(&self) {
        let path = path_in(self.data_dir());
        if !path.is_file() {
            return;
        }
        let Some(snapshot) = read(&path, now_ms()) else {
            tracing::warn!("removing an unreadable or old handoff snapshot");
            let _ = std::fs::remove_file(&path);
            return;
        };
        let mut missing = 0;
        for state in &snapshot.sessions {
            let Some(session) = self.load_session(&state.session_id) else {
                // A persistent agent's session is started by its agent.
                if self.session(&state.session_id).is_none() {
                    missing += 1;
                    tracing::warn!(session = %state.session_id, "not restored after the update");
                }
                continue;
            };
            if let Some(note) = lost_note(state) {
                session.report(&note);
            }
        }
        if missing == 0
            && let Err(error) = std::fs::remove_file(&path)
        {
            tracing::warn!(%error, "could not remove the handoff snapshot");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(written_ms: u64) -> Snapshot {
        Snapshot {
            version: VERSION,
            written_ms,
            sessions: vec![SessionState {
                session_id: "s".into(),
                status: "Working".into(),
                waiting_for_you: true,
                model: Some("m".into()),
                lost_background_commands: 1,
                lost_terminals: 0,
            }],
            work: Vec::new(),
            mcp_clients: vec!["imperium mcp-serve".into()],
        }
    }

    #[test]
    fn it_is_read_back_while_fresh_and_of_this_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(dir.path());
        write(&path, &snapshot(1_000)).unwrap();
        assert_eq!(read(&path, 2_000), Some(snapshot(1_000)));
        assert_eq!(read(&path, 2 * 60 * 60 * 1_000), None);
        let other = Snapshot {
            version: VERSION + 1,
            ..snapshot(1_000)
        };
        write(&path, &other).unwrap();
        assert_eq!(read(&path, 2_000), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_session_is_told_only_when_something_was_lost() {
        let mut state = snapshot(0).sessions.remove(0);
        assert!(
            lost_note(&state)
                .unwrap()
                .contains("1 background command(s)")
        );
        state.lost_background_commands = 0;
        assert_eq!(lost_note(&state), None);
    }
}
