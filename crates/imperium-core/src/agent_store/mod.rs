//! What a persistent agent keeps on disk, in `<data>/agents/<id>/`: a format version, the parts
//! of its status that outlive a restart, and its activity record. The folder is one of the
//! daemon's guarded stores, so no tool or command of a session reads or writes it.

use imperium_protocol::agents::AgentActivityEntry;
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub(crate) mod inbox;
pub(crate) mod notes;
pub(crate) mod status;

/// The format of the files here.
const VERSION: u32 = 1;
/// The size `activity.jsonl` is rotated at; one older copy is kept.
const ACTIVITY_CAP: u64 = 5 * 1024 * 1024;
const VERSION_FILE: &str = "version";
const STATE_FILE: &str = "state.json";
const ACTIVITY: &str = "activity.jsonl";
const OLDER_ACTIVITY: &str = "activity.1.jsonl";

/// The parts of an agent's status that a restart must not lose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Saved {
    #[serde(default)]
    pub(crate) blocked: bool,
    /// Summaries that failed one after another.
    #[serde(default)]
    pub(crate) summary_failures: u32,
}

/// One agent's folder.
#[derive(Debug, Clone)]
pub(crate) struct AgentStore {
    dir: PathBuf,
}

/// The folder of `agent_id`; `None` for an id that is not one plain name.
fn folder(data_dir: &Path, agent_id: &str) -> Option<PathBuf> {
    let plain = !agent_id.is_empty()
        && agent_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    plain.then(|| {
        data_dir
            .join(crate::state::protect::AGENTS_DIR)
            .join(agent_id)
    })
}

/// Refuses a folder written by a newer format, or one whose version cannot be read.
fn check_version(dir: &Path) -> Result<bool, String> {
    let text = match std::fs::read_to_string(dir.join(VERSION_FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("the agent's store cannot be read: {error}")),
    };
    match text.trim().parse::<u32>() {
        Ok(found) if found <= VERSION => Ok(true),
        _ => Err("the agent's store was written by a newer version of Imperium".to_string()),
    }
}

impl AgentStore {
    /// The store of `agent_id`, created when the agent has none yet.
    pub(crate) fn open(data_dir: &Path, agent_id: &str) -> Result<Self, String> {
        let dir = folder(data_dir, agent_id).ok_or("the agent's id cannot name a folder")?;
        let failed = |error: std::io::Error| format!("the agent's store cannot be made: {error}");
        if !check_version(&dir)? {
            std::fs::create_dir_all(&dir).map_err(failed)?;
            std::fs::write(dir.join(VERSION_FILE), VERSION.to_string()).map_err(failed)?;
        }
        Ok(Self { dir })
    }

    /// The saved state; the default for none, or one that cannot be read.
    pub(crate) fn load(&self) -> Saved {
        std::fs::read(self.dir.join(STATE_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, saved: Saved) {
        let bytes = serde_json::to_vec(&saved).unwrap_or_default();
        let next = self.dir.join("state.json.tmp");
        if let Err(error) = std::fs::write(&next, bytes)
            .and_then(|()| std::fs::rename(&next, self.dir.join(STATE_FILE)))
        {
            tracing::warn!(%error, "could not keep an agent's state");
        }
    }

    /// Adds one entry to the activity record.
    pub(crate) fn append(&self, entry: &AgentActivityEntry) {
        if let Err(error) = self.append_within(entry, ACTIVITY_CAP) {
            tracing::warn!(%error, "could not record an agent's activity");
        }
    }

    fn append_within(&self, entry: &AgentActivityEntry, cap: u64) -> std::io::Result<()> {
        let path = self.dir.join(ACTIVITY);
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        let size = std::fs::metadata(&path).map_or(0, |meta| meta.len());
        if size > 0 && size + line.len() as u64 > cap {
            std::fs::rename(&path, self.dir.join(OLDER_ACTIVITY))?;
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(&line)
    }
}

/// Entries of the agent later than `after_ms`, oldest first, at most `limit`. An agent with no
/// store has none; a line that cannot be read is skipped.
pub(crate) fn activity(
    data_dir: &Path,
    agent_id: &str,
    after_ms: Option<u64>,
    limit: usize,
) -> Result<Vec<AgentActivityEntry>, String> {
    let dir = folder(data_dir, agent_id).ok_or("the agent's id cannot name a folder")?;
    check_version(&dir)?;
    let mut entries: Vec<AgentActivityEntry> = [OLDER_ACTIVITY, ACTIVITY]
        .iter()
        .filter_map(|name| std::fs::read_to_string(dir.join(name)).ok())
        .flat_map(|text| {
            text.lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect::<Vec<AgentActivityEntry>>()
        })
        .filter(|entry| after_ms.is_none_or(|after| entry.at_ms > after))
        .collect();
    entries.sort_by_key(|entry| entry.at_ms);
    entries.truncate(limit);
    Ok(entries)
}

/// Deletes the agent's folder with the agent.
pub(crate) fn remove(data_dir: &Path, agent_id: &str) {
    notes::remove(data_dir, agent_id);
    let Some(dir) = folder(data_dir, agent_id) else {
        return;
    };
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%error, "could not delete an agent's store");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_protocol::agents::AgentActivityKind;

    fn entry(at_ms: u64) -> AgentActivityEntry {
        AgentActivityEntry {
            at_ms,
            kind: AgentActivityKind::TurnStarted,
            text: String::new(),
            session_id: None,
            tokens: None,
        }
    }

    #[test]
    fn a_missing_store_is_created_and_deleted_with_the_agent() {
        let data = tempfile::tempdir().unwrap();
        AgentStore::open(data.path(), "a1").unwrap();
        assert!(data.path().join("agents/a1/version").is_file());
        remove(data.path(), "a1");
        assert!(!data.path().join("agents/a1").exists());
        assert!(AgentStore::open(data.path(), "..").is_err());
    }

    #[test]
    fn a_newer_store_is_neither_used_nor_overwritten() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join("agents/a1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("version"), "2").unwrap();
        assert!(AgentStore::open(data.path(), "a1").is_err());
        assert!(activity(data.path(), "a1", None, 10).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("version")).unwrap(), "2");
    }

    #[test]
    fn activity_comes_back_after_a_time_in_order_across_a_rotation() {
        let data = tempfile::tempdir().unwrap();
        let store = AgentStore::open(data.path(), "a1").unwrap();
        for at in 1..=4 {
            store.append_within(&entry(at), 100).unwrap();
        }
        assert!(data.path().join("agents/a1/activity.1.jsonl").is_file());
        let times: Vec<u64> = activity(data.path(), "a1", Some(2), 10)
            .unwrap()
            .iter()
            .map(|entry| entry.at_ms)
            .collect();
        assert_eq!(times, [3, 4]);
    }
}
