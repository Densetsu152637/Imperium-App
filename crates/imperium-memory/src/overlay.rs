//! A branch's memory changes, kept aside until they are applied (MG/6): one JSON file per changed
//! global entry or `Memory.md` section under `<data>/sessions/<id>.memory/`, each with the shared
//! text it was based on. This module only stores and applies them; diverting a branch's writes
//! here and the merge hooks are not wired yet.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::environment::EnvironmentMemory;
use crate::{MemoryError, Scope, Store, io};

/// One change waiting over the shared memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    /// A `Memory.md` section; a global entry otherwise.
    pub section: bool,
    pub name: String,
    /// The shared text when the branch first changed it; `None` when there was none.
    pub base: Option<String>,
    /// The new text; `None` is a forget.
    pub text: Option<String>,
}

/// The waiting changes of one branch.
#[derive(Debug, Clone)]
pub struct Overlay {
    dir: PathBuf,
}

/// What [`Overlay::apply`] did, by name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub applied: Vec<String>,
    /// The shared text changed since the branch read it: left as it is, and still waiting.
    pub conflicts: Vec<String>,
}

impl Overlay {
    pub fn new(data_dir: &Path, session: &str) -> Self {
        Overlay {
            dir: data_dir.join("sessions").join(format!("{session}.memory")),
        }
    }

    fn file(&self, section: bool, name: &str) -> PathBuf {
        // Section names are free text: spelled in hex, none can leave the folder.
        let hex: String = name.bytes().map(|byte| format!("{byte:02x}")).collect();
        let kind = if section { "section" } else { "entry" };
        self.dir.join(format!("{kind}-{hex}.json"))
    }

    /// Every waiting change, sorted by name.
    pub fn list(&self) -> Vec<Waiting> {
        let Ok(files) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut waiting: Vec<Waiting> = files
            .flatten()
            .filter_map(|file| std::fs::read(file.path()).ok())
            .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
            .collect();
        waiting.sort_by(|a, b| (&a.name, a.section).cmp(&(&b.name, b.section)));
        waiting
    }

    /// Records a change. Of a second change to the same entry, the first one's base stays.
    pub fn put(&self, mut change: Waiting) -> Result<(), MemoryError> {
        std::fs::create_dir_all(&self.dir).map_err(|error| io(&self.dir, error))?;
        let path = self.file(change.section, &change.name);
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(earlier) = serde_json::from_slice::<Waiting>(&bytes)
        {
            change.base = earlier.base;
        }
        let bytes =
            serde_json::to_vec(&change).map_err(|error| MemoryError::Edit(error.to_string()))?;
        std::fs::write(&path, bytes).map_err(|error| io(&path, error))
    }

    /// Discards one change.
    pub fn remove(&self, section: bool, name: &str) -> Result<(), MemoryError> {
        let path = self.file(section, name);
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(io(&path, error)),
            _ => Ok(()),
        }
    }

    /// Discards them all (a deleted branch).
    pub fn discard(&self) -> Result<(), MemoryError> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(io(&self.dir, error)),
            _ => Ok(()),
        }
    }

    /// Writes into the shared memory the changes `allowed` admits (the write policy and MG/3),
    /// except those whose shared text changed meanwhile. What is declined or in conflict stays.
    pub fn apply(
        &self,
        store: &Store,
        environment: Option<&EnvironmentMemory>,
        allowed: impl Fn(&Waiting) -> bool,
    ) -> Result<Applied, MemoryError> {
        let mut done = Applied::default();
        for change in self.list() {
            if !allowed(&change) {
                continue;
            }
            let now = if change.section {
                match environment {
                    Some(memory) => memory.section_text(&change.name),
                    None => continue,
                }
            } else {
                store
                    .get(&change.name)
                    .and_then(|entry| std::fs::read_to_string(entry.path).ok())
            };
            if now != change.base && now != change.text {
                done.conflicts.push(change.name);
                continue;
            }
            if now != change.text {
                match (&change.text, environment) {
                    (text, Some(memory)) if change.section => {
                        memory.set_section(&change.name, text.as_deref())?;
                    }
                    (Some(text), _) => store.restore(&change.name, text)?,
                    (None, _) => {
                        store.trash(&change.name, Scope::Global)?;
                    }
                }
            }
            self.remove(change.section, &change.name)?;
            done.applied.push(change.name);
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewEntry;

    fn change(base: Option<&str>, text: Option<&str>) -> Waiting {
        Waiting {
            section: false,
            name: "shell".into(),
            base: base.map(str::to_string),
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn a_changed_shared_entry_is_a_conflict_and_a_declined_one_waits() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        let entry = store
            .save(NewEntry {
                name: "shell".into(),
                description: "the shell".into(),
                kind: "user".into(),
                scope: Scope::Global,
                source: "test".into(),
                body: "bash".into(),
            })
            .unwrap();
        let shared = std::fs::read_to_string(&entry.path).unwrap();
        let overlay = Overlay::new(data.path(), "branch");

        overlay.put(change(Some("older"), Some("new"))).unwrap();
        let done = overlay.apply(&store, None, |_| true).unwrap();
        assert_eq!(done.conflicts, ["shell"]);
        assert_eq!(std::fs::read_to_string(&entry.path).unwrap(), shared);
        assert_eq!(overlay.list().len(), 1);

        overlay.discard().unwrap();
        overlay.put(change(Some(&shared), None)).unwrap();
        assert_eq!(
            overlay.apply(&store, None, |_| false).unwrap(),
            Applied::default()
        );
        assert!(entry.path.is_file());
        let done = overlay.apply(&store, None, |_| true).unwrap();
        assert_eq!(done.applied, ["shell"]);
        assert!(!entry.path.exists() && overlay.list().is_empty());
    }
}
