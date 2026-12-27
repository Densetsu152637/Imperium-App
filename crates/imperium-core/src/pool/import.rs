//! The prompter's import of a writer task's returned bundle. The bundle is hostile: its size,
//! its one ref and the task it names are checked here, and [`crate::wire_snapshot::replay`] does
//! the rest (objects checked, built on the wire commit only, left-out paths, unsafe names and
//! links refused, files that change how git behaves held for the user). No branch or work tree
//! changes; the result is kept at `refs/pool/<task>/result`.

// Its caller is the dispatch of writer tasks, which this computer does not have yet.
#![cfg_attr(not(test), allow(dead_code))]

use std::collections::BTreeSet;
use std::path::Path;

use base64::Engine;

use crate::pack_scan;
use crate::wire_snapshot::{self, Limits, ReplayRequest, Replayed};

/// Most bytes of a returned bundle; the worker sends no larger one.
const MAX_BUNDLE: u64 = 16 << 20;

pub(super) struct Returned<'a> {
    /// The project's repository.
    pub(super) top: &'a Path,
    /// An absolute folder for temporary files.
    pub(super) scratch: &'a Path,
    /// The id this computer gave the task.
    pub(super) task: &'a str,
    /// The `bundle` event's data, base64.
    pub(super) data: &'a str,
    /// The wire commit that was sent.
    pub(super) wire: &'a str,
    /// The commit the wire commit was taken from.
    pub(super) base: &'a str,
    pub(super) left_out: &'a BTreeSet<String>,
    /// The user, from the app or the CLI, accepted the files a held import named.
    pub(super) accept_held: bool,
}

pub(super) fn import(returned: &Returned<'_>) -> Result<Replayed, String> {
    let task = returned.task;
    let plain = !task.is_empty()
        && task
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !plain {
        return Err("not a task id".into());
    }
    if returned.data.len() as u64 > MAX_BUNDLE.div_ceil(3) * 4 {
        return Err("the returned bundle is over the size limit".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(returned.data)
        .map_err(|_| "the returned bundle is not readable".to_string())?;
    let file = returned.scratch.join(format!("returned-{task}.bundle"));
    std::fs::write(&file, bytes).map_err(|error| format!("scratch folder: {error}"))?;
    let done = replay(returned, &file);
    let _ = std::fs::remove_file(&file);
    done
}

fn replay(returned: &Returned<'_>, bundle: &Path) -> Result<Replayed, String> {
    let namespace = format!("refs/pool/{}", returned.task);
    let header = pack_scan::header(bundle)?;
    let head = format!("{namespace}/head");
    if !matches!(header.heads.as_slice(), [(_, name)] if *name == head) {
        return Err("the returned bundle names a ref that is not the task's".into());
    }
    if header.prerequisites.as_slice() != [returned.wire] {
        return Err("the returned bundle does not build on what was sent".into());
    }
    wire_snapshot::replay(&ReplayRequest {
        top: returned.top,
        scratch: returned.scratch,
        bundle,
        namespace: &namespace,
        wire: returned.wire,
        base: returned.base,
        left_out: returned.left_out,
        accept_held: returned.accept_held,
        limits: Limits {
            max_bytes: MAX_BUNDLE,
            ..Limits::default()
        },
    })
}

#[cfg(test)]
#[path = "import/tests.rs"]
mod tests;
