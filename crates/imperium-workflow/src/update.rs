//! Policy pack updates: a pack fetched from a source the user configured is compared with the
//! version already pinned, shown as a diff in plain words, and applied only when the user
//! accepts it. Accepted versions are pinned by the SHA-256 of their content, which is checked
//! again every time a session loads the pack.
//!
//! This module holds reading a folder into a [`Snapshot`], hashing it, the [`Diff`] between two
//! snapshots, the user's source list ([`Sources`]), the on-disk [`PackStore`] of pins and
//! pending updates, and [`fetch`], the only part that uses the network.

mod diff;
mod fetch;
mod findings;
mod snapshot;
mod sources;
mod store;
#[cfg(test)]
mod tests;

use std::path::Path;

pub use diff::{Area, Change, Diff, FileChange, Finding};
pub use fetch::fetch;
pub use snapshot::Snapshot;
pub use sources::{Source, Sources, check_revision, check_url};
pub use store::{AcceptError, PackStore, Pending, Pin, Pinned, PinnedPack, PinnedSnapshot};

/// The manifest file a pack may carry.
const MANIFEST: &str = "imperium-workflow.toml";
/// Most files a pack may hold.
pub const MAX_FILES: usize = 2000;
/// Largest single file in a pack.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Largest pack, in bytes.
pub const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
/// Shortest hash prefix that accepts an update.
pub const MIN_HASH_PREFIX: usize = 12;

/// The path of the [`Finding`] that [`baseline`] returns: it is about no file of the pack.
pub const BASELINE: &str = "pinned version";

/// The pinned version of `name` to compare a pending one with and, when there is none, what that
/// means for the review. That finding may loosen what agents must do when the pin cannot be
/// verified, or when this would be the first pack pinned.
pub fn baseline(store: &PackStore, name: &str) -> (Option<PinnedSnapshot>, Option<Finding>) {
    let first = store.pins().map(|pins| pins.is_empty()).unwrap_or(true);
    let bundled = if first {
        " With no folders in workflow.packs, the bundled Imperium Doctrine snapshot also \
         stops loading once this is the first pack pinned."
    } else {
        ""
    };
    let note = |loosening: bool, text: String| Finding {
        loosening,
        path: BASELINE.into(),
        text,
    };
    match store.pinned_snapshot(name) {
        Ok(Some(found)) => (Some(found), None),
        Ok(None) => (
            None,
            Some(note(
                first,
                format!(
                    "NO COMPARISON: nothing is pinned for {name}, so this version is shown in \
                     full and nothing can be flagged as loosening.{bundled}"
                ),
            )),
        ),
        Err(error) => (
            None,
            Some(note(
                true,
                format!(
                    "NO COMPARISON: the pinned version of {name} could not be verified \
                     ({error}), so this version is shown in full and nothing can be flagged as \
                     loosening.{bundled}"
                ),
            )),
        ),
    }
}

/// Why a pack could not be read, staged or pinned.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// The pack, its name or its source breaks a rule; holds the reason.
    #[error("{0}")]
    Invalid(String),
    /// A file operation failed; holds the path and the error.
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> UpdateError + '_ {
    move |error| UpdateError::Io(path.display().to_string(), error)
}

/// Whether `name` may name a source: it becomes a folder name and a pack reference prefix.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && !name.starts_with('.')
        // `project:<path>` is how references name the project's own files, `skill:<name>` a
        // pack's skills.
        && name != "project"
        && name != "skill"
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn check_name(name: &str) -> Result<(), UpdateError> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(UpdateError::Invalid(format!(
            "{name:?} cannot name a pack source: use 1-40 letters, digits, '-', '_' or '.', not starting with '.'"
        )))
    }
}
