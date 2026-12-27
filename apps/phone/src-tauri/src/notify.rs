//! What the phone notifies about, with no Tauri or Android type in it, so it is tested on any
//! machine. A notification is built from the computer's name and the kind of event only, never
//! from text a computer sent. The settings and the approvals already notified are kept in the
//! app's private folder, where the foreground app (`alerts`) and the Android background check
//! (`background`) both read them.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const SETTINGS_FILE: &str = "notify-settings.json";
const NOTIFIED_FILE: &str = "notified.json";
/// How many notified approvals are remembered; the oldest are forgotten first.
const REMEMBERED: usize = 500;

/// Held over every read and change of the files: the job runs in the app's process.
static FILES: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Approval,
    ScheduleFailed,
    BudgetAlert,
    Finished,
}

impl Kind {
    fn body(self) -> &'static str {
        match self {
            Kind::Approval => "A request is waiting for your approval",
            Kind::ScheduleFailed => "A scheduled task failed",
            Kind::BudgetAlert => "A budget alert was raised",
            Kind::Finished => "A session stopped working",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    /// The platform's notification id: the same event replaces its own notification.
    pub id: i32,
    pub title: String,
    pub body: String,
}

/// The note for `kind` on the computer named `computer`; `key` only tells events apart.
pub fn note(kind: Kind, computer: &str, key: &str) -> Note {
    let mut hasher = DefaultHasher::new();
    (computer, kind.body(), key).hash(&mut hasher);
    Note {
        id: (hasher.finish() & 0x7fff_ffff) as i32,
        title: computer.to_string(),
        body: kind.body().to_string(),
    }
}

/// The two switches of the settings screen, both on until the user turns them off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifySettings {
    pub notifications: bool,
    /// Android only: check for approvals while the app is closed.
    pub background: bool,
}

impl Default for NotifySettings {
    fn default() -> Self {
        NotifySettings {
            notifications: true,
            background: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Notifier {
    dir: PathBuf,
}

fn lock() -> MutexGuard<'static, ()> {
    FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Notifier {
    pub fn new(dir: &Path) -> Self {
        Notifier {
            dir: dir.to_path_buf(),
        }
    }

    /// The saved switches. A damaged file reads as both off: the user may have turned them off.
    pub fn settings(&self) -> NotifySettings {
        let _files = lock();
        match std::fs::read(self.dir.join(SETTINGS_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or(NotifySettings {
                notifications: false,
                background: false,
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => NotifySettings::default(),
            Err(_) => NotifySettings {
                notifications: false,
                background: false,
            },
        }
    }

    pub fn set_settings(&self, settings: NotifySettings) -> Result<(), String> {
        let _files = lock();
        self.write(SETTINGS_FILE, &settings)
    }

    /// Whether the background check should be scheduled, with `paired` computers.
    pub fn wants_background(&self, paired: usize) -> bool {
        let settings = self.settings();
        paired > 0 && settings.notifications && settings.background
    }

    /// Notes for the requests in an `approvals.list` result (or one `approval.requested`) that
    /// were not notified before. Empty, and nothing is remembered, while notifications are off.
    pub fn approvals(&self, computer: &str, name: &str, listed: &[Value]) -> Vec<Note> {
        if !self.settings().notifications {
            return Vec::new();
        }
        let _files = lock();
        let mut notified: Vec<String> = std::fs::read(self.dir.join(NOTIFIED_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut notes = Vec::new();
        for approval in listed {
            let (Some(id), Some(requested_at)) =
                (approval["id"].as_u64(), approval["requested_at"].as_str())
            else {
                continue;
            };
            // The daemon numbers requests from one again after a restart, so the time is part.
            let key = format!("{computer}|{id}|{requested_at}");
            if !notified.contains(&key) {
                notes.push(note(Kind::Approval, name, &key));
                notified.push(key);
            }
        }
        if !notes.is_empty() {
            let excess = notified.len().saturating_sub(REMEMBERED);
            notified.drain(..excess);
            // A list that cannot be saved costs a repeated notification, never a missed one.
            let _ = self.write(NOTIFIED_FILE, &notified);
        }
        notes
    }

    /// Notes for a notification a computer sent.
    pub fn event(&self, computer: &str, name: &str, method: &str, params: &Value) -> Vec<Note> {
        if !self.settings().notifications {
            return Vec::new();
        }
        match method {
            "approval.requested" => self.approvals(computer, name, std::slice::from_ref(params)),
            "schedule.event" if params["status"] == "failed" => {
                let key = format!("{}|{}", params["schedule_id"], params["run_id"]);
                vec![note(Kind::ScheduleFailed, name, &key)]
            }
            "budgets.alert" => {
                let key = format!("{}|{}", params["budget_id"], params["threshold"]);
                vec![note(Kind::BudgetAlert, name, &key)]
            }
            _ => Vec::new(),
        }
    }

    /// Notes for the sessions in a `session.list` result that were working at the last look and
    /// are not now. `working` holds that look, and is updated.
    pub fn finished(
        &self,
        name: &str,
        listed: &[Value],
        working: &mut HashMap<String, bool>,
    ) -> Vec<Note> {
        let mut notes = Vec::new();
        let mut next = HashMap::new();
        for session in listed {
            let Some(id) = session["session_id"].as_str() else {
                continue;
            };
            let now = session["status"] == "working";
            if !now && working.get(id) == Some(&true) {
                notes.push(note(Kind::Finished, name, id));
            }
            next.insert(id.to_string(), now);
        }
        *working = next;
        if !self.settings().notifications {
            notes.clear();
        }
        notes
    }

    fn write<T: Serialize>(&self, file: &str, value: &T) -> Result<(), String> {
        let fail =
            |error: std::io::Error| format!("the notification settings were not saved: {error}");
        let bytes = serde_json::to_vec(value)
            .map_err(|error| format!("the notification settings were not saved: {error}"))?;
        let path = self.dir.join(file);
        let partial = path.with_extension("partial");
        std::fs::write(&partial, bytes).map_err(fail)?;
        std::fs::rename(&partial, &path).map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn approval(id: u64, at: &str) -> Value {
        json!({"id": id, "requested_at": at, "summary": "SECRET TEXT", "kind": "SECRET TEXT"})
    }

    #[test]
    fn an_approval_is_notified_once() {
        let dir = tempfile::tempdir().unwrap();
        let notifier = Notifier::new(dir.path());
        let listed = [approval(1, "t1")];
        assert_eq!(notifier.approvals("c1", "pc", &listed).len(), 1);
        // The background check opens its own notifier over the same folder.
        let again = Notifier::new(dir.path());
        assert!(again.approvals("c1", "pc", &listed).is_empty());
        assert!(
            again
                .event("c1", "pc", "approval.requested", &listed[0])
                .is_empty()
        );
        assert_eq!(again.approvals("c1", "pc", &[approval(1, "t2")]).len(), 1);
    }

    #[test]
    fn title_and_body_come_from_the_name_and_the_kind_only() {
        let dir = tempfile::tempdir().unwrap();
        let notifier = Notifier::new(dir.path());
        let secret = json!({"schedule_id": "s", "status": "failed", "summary": "SECRET TEXT",
            "budget_id": "b", "label": "SECRET TEXT", "message": "SECRET TEXT", "threshold": 80});
        let mut working = HashMap::new();
        let session =
            |status| [json!({"session_id": "x", "status": status, "title": "SECRET TEXT"})];
        assert!(
            notifier
                .finished("pc", &session("working"), &mut working)
                .is_empty()
        );
        let mut notes = notifier.finished("pc", &session("idle"), &mut working);
        notes.extend(notifier.approvals("c1", "pc", &[approval(1, "t")]));
        notes.extend(notifier.event("c1", "pc", "schedule.event", &secret));
        notes.extend(notifier.event("c1", "pc", "budgets.alert", &secret));
        assert_eq!(notes.len(), 4);
        for note in notes {
            assert_eq!(note.title, "pc");
            assert!(!note.body.contains("SECRET"), "{}", note.body);
        }
    }

    #[test]
    fn a_switch_that_is_off_stops_its_notifications_and_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let notifier = Notifier::new(dir.path());
        assert!(notifier.wants_background(1));
        assert!(!notifier.wants_background(0));
        for (notifications, background) in [(true, false), (false, true)] {
            notifier
                .set_settings(NotifySettings {
                    notifications,
                    background,
                })
                .unwrap();
            assert!(!notifier.wants_background(1));
        }
        assert!(
            notifier
                .approvals("c1", "pc", &[approval(1, "t")])
                .is_empty()
        );
        std::fs::write(dir.path().join(SETTINGS_FILE), "{").unwrap();
        assert!(!notifier.settings().notifications);
    }
}
