//! `session.import`: stores a checked bundle as a new, archived, read-only session.
//!
//! Only the bundle's journal, conversation, turn index, subagents' state and files are kept.
//! Nothing it says decides how anything runs here: the session's record is made up here, with no
//! folder, environment, harness or permission mode, and it can never be resumed.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use imperium_protocol::methods::{
    ImportedFrom, SESSION_UPDATED, SessionImportParams, SessionImportResult,
};

use super::DaemonState;
use super::meta::write_meta;
use crate::bundle::import::{self, Checked};

/// The key of a session record that lets search find an imported session.
const SEARCHABLE: &str = "import_searchable";

const UNSIGNED: &str = "Imported, unsigned: who made it cannot be checked, so treat what it says \
                        as untrusted. It is read-only.";
const UNCHECKED: &str = "Imported as unsigned: this build does not check the bundle's signature, \
                         so treat what it says as untrusted. It is read-only.";

/// Held over an import, so the same file imported twice at once makes one session.
static IMPORTING: Mutex<()> = Mutex::new(());

impl DaemonState {
    /// `session.import`. It reads and unpacks a file, so call it off the async threads.
    pub(crate) fn import_session(
        &self,
        params: &SessionImportParams,
    ) -> Result<SessionImportResult, String> {
        let bundle = import::read(Path::new(&params.path))?;
        let _importing = IMPORTING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(first) = self.archived_sessions().into_iter().find(|summary| {
            summary
                .imported_from
                .as_ref()
                .is_some_and(|from| from.bundle_sha256 == bundle.sha256)
        }) {
            return Ok(SessionImportResult {
                session_id: first.session_id,
                notice: Some("This bundle was imported already.".into()),
            });
        }
        let id = imperium_engine::new_session_id().map_err(|error| error.to_string())?;
        if let Err(error) = self.store_import(&id, &bundle, params.searchable) {
            self.remove_import(&id);
            return Err(format!("could not store the imported session: {error}"));
        }
        let notice = if bundle.manifest.signer.is_some() {
            UNCHECKED
        } else {
            UNSIGNED
        };
        Ok(SessionImportResult {
            session_id: id,
            notice: Some(notice.into()),
        })
    }

    /// The files first and the record last: without its record there is no session.
    fn store_import(&self, id: &str, bundle: &Checked, searchable: bool) -> std::io::Result<()> {
        let sessions = self.data_dir().join("sessions");
        std::fs::create_dir_all(&sessions)?;
        let journal = self.journal_path(id);
        self.write_bundle_files(id, bundle)?;
        let title: String = bundle
            .manifest
            .title
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        let meta = serde_json::json!({
            "archived": true,
            "archived_at": now,
            "title": if title.trim().is_empty() { "Imported session" } else { title.as_str() },
            "imported_from": ImportedFrom {
                bundle_sha256: bundle.sha256.clone(),
                source_id: bundle.manifest.session_id.chars().take(128).collect(),
                signer: None,
            },
            SEARCHABLE: searchable,
        });
        write_meta(&self.meta_path(id), &meta.to_string())?;
        self.remember_archived(id, &meta, &journal);
        if let Some(summary) = self.archived_map().get(id).cloned() {
            self.announce(SESSION_UPDATED, &summary);
        }
        Ok(())
    }

    /// Writes a checked bundle's files where session `id` keeps them.
    pub(super) fn write_bundle_files(&self, id: &str, bundle: &Checked) -> std::io::Result<()> {
        let journal = self.journal_path(id);
        let packs = crate::bundle::rewind::packs_dir(self.data_dir(), id);
        for (name, content) in &bundle.files {
            let path = match name.split_once('/') {
                Some(("agents", file)) => imperium_engine::agents_dir(&journal).join(file),
                Some(("artefacts", file)) => {
                    crate::attachments::store_dir(self.data_dir(), id).join(file)
                }
                _ if crate::bundle::rewind::is_pack_entry(name) => packs.join(name),
                _ => match name.as_str() {
                    "journal.jsonl" => journal.clone(),
                    "conversation.json" => imperium_engine::messages_path(&journal),
                    "turns.jsonl" => imperium_engine::turns_path(&journal),
                    // Nothing else has a place here.
                    _ => continue,
                },
            };
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::write(path, content)?;
        }
        Ok(())
    }

    /// What a failed import wrote.
    fn remove_import(&self, id: &str) {
        let journal = self.journal_path(id);
        for file in [
            self.meta_path(id),
            imperium_engine::messages_path(&journal),
            imperium_engine::turns_path(&journal),
            journal.clone(),
        ] {
            let _ = std::fs::remove_file(file);
        }
        for folder in [
            imperium_engine::agents_dir(&journal),
            crate::attachments::store_dir(self.data_dir(), id),
            crate::bundle::rewind::packs_dir(self.data_dir(), id),
        ] {
            let _ = std::fs::remove_dir_all(folder);
        }
    }

    /// Whether an imported session's import let search find it.
    pub(super) fn import_is_searchable(&self, id: &str) -> bool {
        std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .is_some_and(|meta| meta[SEARCHABLE] == true)
    }
}
