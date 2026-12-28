use std::path::Path;

use imperium_config::HarnessMode;
use imperium_protocol::methods::{ImportedFrom, ScheduleRunRef, SessionAway, WorkflowSummary};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What a session is, beyond where it works: kept in its `.meta.json` under these keys and
/// carried across restarts. Every field is absent in an ordinary and in an older record. Set
/// at creation ([`SessionOptions`](super::SessionOptions)) or later
/// ([`DaemonState::update_session_marks`](super::DaemonState::update_session_marks)).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionMarks {
    /// The schedule run the session is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleRunRef>,
    /// Set once that run is over; none in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_over: Option<bool>,
    /// The session kind, such as a workflow run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The workflow run of a session of that kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowSummary>,
    /// Set for a session made from a bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_from: Option<ImportedFrom>,
    /// Set while the conversation is on another computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away: Option<SessionAway>,
    /// The task scope mode the session was created with; none in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_scope: Option<HarnessMode>,
}

impl SessionMarks {
    /// The marks of a session record. A key that is missing or unreadable is left unset,
    /// without losing the others.
    pub(super) fn read(meta: &Value) -> Self {
        fn key<T: DeserializeOwned>(meta: &Value, name: &str) -> Option<T> {
            serde_json::from_value(meta.get(name)?.clone()).ok()
        }
        SessionMarks {
            schedule: key(meta, "schedule"),
            schedule_over: key(meta, "schedule_over"),
            kind: key(meta, "kind"),
            workflow: key(meta, "workflow"),
            imported_from: key(meta, "imported_from"),
            away: key(meta, "away"),
            task_scope: key(meta, "task_scope"),
        }
    }

    /// The task scope mode a session runs with. A new session takes `configured`; a restored
    /// one keeps what it recorded. A record from before the mode was written is off, unless the
    /// session has already ejected or culled material (`marked`), which only scopes can recall.
    pub(super) fn task_scope_mode(
        &self,
        resume: bool,
        marked: bool,
        configured: HarnessMode,
    ) -> HarnessMode {
        match self.task_scope {
            Some(recorded) => recorded,
            None if !resume => configured,
            None if marked => HarnessMode::On,
            None => HarnessMode::Off,
        }
    }

    /// Writes the marks into a session record: a set one under its key, an unset one removed.
    pub(super) fn write_into(&self, meta: &mut Map<String, Value>) {
        for name in [
            "schedule",
            "schedule_over",
            "kind",
            "workflow",
            "imported_from",
            "away",
            "task_scope",
        ] {
            meta.remove(name);
        }
        if let Ok(Value::Object(set)) = serde_json::to_value(self) {
            meta.extend(set);
        }
    }
}

/// Writes a session's `.meta.json` so a reader never sees it half written: the text goes to a
/// sibling file first and replaces the record in one rename. A plain `fs::write` truncates the
/// record before filling it, and a branch, fork or restart reading it in that window finds it
/// empty and reports the session as not recorded.
pub(super) fn write_meta(path: &Path, text: &str) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let staged = path.with_file_name(name);
    let written = std::fs::write(&staged, text).and_then(|()| rename_over(&staged, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    written
}

/// Replaces `to` with `from`. On Windows an antivirus scanner, indexer or editor holding the
/// record open makes the rename fail with a sharing violation or access denied for a moment,
/// so it is retried briefly; the old record stays intact throughout.
fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let mut tries = 0;
        loop {
            match std::fs::rename(from, to) {
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied && tries < 4 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    std::fs::rename(from, to)
}

/// How old a staged `.meta.json.*.tmp` file must be before it counts as left by a dead writer
/// rather than a write in flight.
pub(super) const STALE_META_TEMP: std::time::Duration = std::time::Duration::from_secs(3600);

/// Removes staged meta files in `dir` that a crashed write left behind.
pub(crate) fn sweep_stale_meta_temps(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.contains(".meta.json.") && name.ends_with(".tmp")) {
            continue;
        }
        let age = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| std::time::SystemTime::now().duration_since(modified).ok());
        if age.is_some_and(|age| age >= STALE_META_TEMP) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod marks_tests {
    use super::*;

    #[test]
    fn an_older_record_has_no_marks() {
        let meta = serde_json::json!({ "project_dir": "p", "pinned": true });
        assert_eq!(SessionMarks::read(&meta), SessionMarks::default());
    }

    #[test]
    fn marks_round_trip_beside_the_other_keys() {
        let marks = SessionMarks {
            schedule: Some(ScheduleRunRef {
                task_id: "t1".into(),
                run_id: "r1".into(),
            }),
            task_scope: Some(HarnessMode::Off),
            ..SessionMarks::default()
        };
        let mut meta = Map::new();
        meta.insert("pinned".into(), true.into());
        meta.insert("kind".into(), "workflow".into());
        marks.write_into(&mut meta);
        assert_eq!(meta.get("pinned"), Some(&Value::Bool(true)));
        assert!(!meta.contains_key("kind"));
        assert_eq!(SessionMarks::read(&Value::Object(meta)), marks);
    }

    #[test]
    fn a_restored_session_keeps_its_task_scope_mode() {
        use HarnessMode::{Auto, Off, On};
        let none = SessionMarks::default();
        assert_eq!(none.task_scope_mode(false, false, Auto), Auto);
        assert_eq!(none.task_scope_mode(true, false, On), Off);
        assert_eq!(none.task_scope_mode(true, true, Off), On);
        let recorded = SessionMarks {
            task_scope: Some(Off),
            ..SessionMarks::default()
        };
        assert_eq!(recorded.task_scope_mode(true, true, On), Off);
    }

    #[test]
    fn an_unreadable_mark_does_not_lose_the_others() {
        let meta = serde_json::json!({ "schedule": 3, "kind": "workflow" });
        let marks = SessionMarks::read(&meta);
        assert_eq!(marks.schedule, None);
        assert_eq!(marks.kind.as_deref(), Some("workflow"));
    }
}
