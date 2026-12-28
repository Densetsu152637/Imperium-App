//! What a persistent agent keeps on disk, in `<data>/agents/<id>/`: a format version, the parts
//! of its status that outlive a restart, and its activity record. The folder is one of the
//! daemon's guarded stores, so no tool or command of a session reads or writes it.

use imperium_protocol::agents::AgentActivityEntry;
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub(crate) mod inbox;
pub(crate) mod notes;
pub(crate) mod notices;
pub(crate) mod status;
pub(crate) mod status_list;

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

const PAUSED_FILE: &str = "paused";
const DELETED_FILE: &str = "deleted.json";

/// Whether the agent is paused. A store that cannot be looked into counts as paused.
pub(crate) fn is_paused(data_dir: &Path, agent_id: &str) -> bool {
    folder(data_dir, agent_id).is_some_and(|dir| dir.join(PAUSED_FILE).try_exists().unwrap_or(true))
}

/// Keeps the pause across daemon restarts, or lifts it.
pub(crate) fn set_paused(data_dir: &Path, agent_id: &str, paused: bool) -> Result<(), String> {
    let dir = AgentStore::open(data_dir, agent_id)?.dir;
    let marker = dir.join(PAUSED_FILE);
    let done = if paused {
        std::fs::write(marker, [])
    } else {
        match std::fs::remove_file(marker) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    done.map_err(|error| format!("the agent's pause cannot be kept: {error}"))
}

/// Why the daemon paused the agent; `None` for a pause the user asked for.
pub(crate) fn pause_reason(data_dir: &Path, agent_id: &str) -> Option<String> {
    let dir = folder(data_dir, agent_id)?;
    let reason = std::fs::read_to_string(dir.join(PAUSED_FILE)).ok()?;
    Some(reason).filter(|reason| !reason.is_empty())
}

/// Pauses the agent and keeps why.
pub(crate) fn set_paused_for(data_dir: &Path, agent_id: &str, reason: &str) -> Result<(), String> {
    let dir = AgentStore::open(data_dir, agent_id)?.dir;
    std::fs::write(dir.join(PAUSED_FILE), reason)
        .map_err(|error| format!("the agent's pause cannot be kept: {error}"))
}

/// What is kept of a deleted agent until it is purged.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Tombstone {
    pub(crate) environment_id: String,
    pub(crate) agent: imperium_protocol::agents::EnvironmentAgent,
    pub(crate) deleted_at: u64,
}

pub(crate) fn write_tombstone(data_dir: &Path, tombstone: &Tombstone) -> Result<(), String> {
    let dir = AgentStore::open(data_dir, &tombstone.agent.id)?.dir;
    let bytes = serde_json::to_vec(tombstone).map_err(|error| error.to_string())?;
    std::fs::write(dir.join(DELETED_FILE), bytes)
        .map_err(|error| format!("the deleted agent cannot be kept: {error}"))
}

pub(crate) fn tombstone(data_dir: &Path, agent_id: &str) -> Option<Tombstone> {
    let dir = folder(data_dir, agent_id)?;
    serde_json::from_slice(&std::fs::read(dir.join(DELETED_FILE)).ok()?).ok()
}

pub(crate) fn drop_tombstone(data_dir: &Path, agent_id: &str) {
    if let Some(dir) = folder(data_dir, agent_id)
        && let Err(error) = std::fs::remove_file(dir.join(DELETED_FILE))
    {
        tracing::warn!(%error, "could not drop a restored agent's deletion record");
    }
}

/// Every deleted agent still kept, oldest deletion first.
pub(crate) fn tombstones(data_dir: &Path) -> Vec<Tombstone> {
    let mut found: Vec<Tombstone> =
        std::fs::read_dir(data_dir.join(crate::state::protect::AGENTS_DIR))
            .into_iter()
            .flatten()
            .filter_map(|entry| tombstone(data_dir, entry.ok()?.file_name().to_str()?))
            .collect();
    found.sort_by_key(|tombstone| tombstone.deleted_at);
    found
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

    #[test]
    fn a_pause_over_a_budget_keeps_its_reason() {
        let home = tempfile::tempdir().unwrap();
        set_paused_for(home.path(), "a1", "stopped by a budget: daily").unwrap();
        assert!(is_paused(home.path(), "a1"));
        assert_eq!(
            pause_reason(home.path(), "a1").as_deref(),
            Some("stopped by a budget: daily")
        );
        set_paused(home.path(), "a1", false).unwrap();
        set_paused(home.path(), "a1", true).unwrap();
        assert_eq!(pause_reason(home.path(), "a1"), None);
    }

    #[test]
    fn a_pause_and_a_deletion_record_are_kept_in_the_store() {
        let home = tempfile::tempdir().unwrap();
        assert!(!is_paused(home.path(), "a1"));
        set_paused(home.path(), "a1", true).unwrap();
        assert!(is_paused(home.path(), "a1"));
        set_paused(home.path(), "a1", false).unwrap();
        assert!(!is_paused(home.path(), "a1"));

        let agent = serde_json::from_value(serde_json::json!({
            "id": "a1", "name": "Planner", "role": "", "session_id": null, "initiative": "off"
        }))
        .unwrap();
        let kept = Tombstone {
            environment_id: "e".into(),
            agent,
            deleted_at: 5,
        };
        write_tombstone(home.path(), &kept).unwrap();
        assert_eq!(tombstones(home.path()).len(), 1);
        drop_tombstone(home.path(), "a1");
        assert!(tombstone(home.path(), "a1").is_none());
    }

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
