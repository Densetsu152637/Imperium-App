//! The files that go with a session: those attached to its messages and those its agents made.
//!
//! The journal only names them. What is at a path now may not be what was there then, so a file is
//! read only from the session's own attachments folder or from inside one of the session's folders,
//! through a handle that cannot be led out of it by a link.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use cap_std::fs::{Dir, OpenOptions};
use imperium_protocol::methods::SessionSummary;
use imperium_protocol::session::SessionEvent;

use super::BundleError;
use crate::export::redaction::{
    self, ArtefactContent, Artefacts, LOOKED_AT, is_chosen, looks_binary, made_name,
};
use crate::state::DaemonState;

/// A file the journal names.
struct Named {
    path: String,
    name: String,
}

/// The session's files by the name they are shared under, each name once. A binary one that is not
/// `chosen` is not read in full. Fails when the files together are over `limit` bytes.
pub(super) fn collect(
    state: &DaemonState,
    id: &str,
    chosen: &[String],
    limit: u64,
) -> Result<Artefacts, BundleError> {
    let Some((_, events)) = state.transcript_source(id) else {
        return Err(redaction::RedactionError::NoSession(id.into()).into());
    };
    let mut seen = BTreeSet::new();
    let mut named = Vec::new();
    let mut add = |path: &str, name: &str| {
        // An empty path is an attachment that came from another computer: there is no file.
        if !path.is_empty() && seen.insert(path.to_string()) {
            named.push(Named {
                path: path.into(),
                name: name.into(),
            });
        }
    };
    for event in &events {
        match &event.event {
            SessionEvent::TurnStarted { attachments, .. }
            | SessionEvent::Steered { attachments, .. } => {
                for attachment in attachments {
                    add(&attachment.path, &attachment.name);
                }
            }
            SessionEvent::MediaCreated { path, .. } => {
                add(path, path.rsplit(['/', '\\']).next().unwrap_or_default());
            }
            _ => {}
        }
    }
    let roots = roots(state, id);
    let mut names = BTreeSet::new();
    let mut left = limit;
    let mut artefacts = Vec::with_capacity(named.len());
    for (index, file) in named.into_iter().enumerate() {
        let name = shared_name(index, &file.name, &mut names);
        let found = roots
            .iter()
            .find_map(|root| open(root, Path::new(&file.path)));
        let content = match found {
            Some(file) => read(file, is_chosen(chosen, index, &name), &mut left).map_err(
                |over| match over {
                    Unread::OverLimit => {
                        BundleError::TooLarge(format!("artefact {}", index + 1), limit)
                    }
                    Unread::Io(error) => error.into(),
                },
            )?,
            None => ArtefactContent::Unreadable,
        };
        artefacts.push((name, content));
    }
    Ok(artefacts)
}

/// The folders whose files may be read: the session's attachments, and the folders it works in
/// while they are on this machine.
fn roots(state: &DaemonState, id: &str) -> Vec<PathBuf> {
    let mut roots = vec![crate::attachments::store_dir(state.data_dir(), id)];
    let summary = redaction::summary_of(state, id);
    let environment = redaction::environment_of(state, summary.as_ref());
    let Some(SessionSummary {
        project_dir,
        environment_id,
        folders,
        ..
    }) = summary
    else {
        return roots;
    };
    // A path of a container, of WSL or of another machine means something else here, and where the
    // session ran is not known once its environment is gone.
    let here = match environment {
        Some(environment) => !environment.runtime.is_remote(),
        None => environment_id.is_none(),
    };
    if here {
        roots.extend(
            std::iter::once(project_dir)
                .chain(folders)
                .map(PathBuf::from)
                .filter(|folder| folder.is_absolute()),
        );
    }
    roots
}

/// The plain file at `path` when it is inside `root`; a relative path is `root`'s own.
fn open(root: &Path, path: &Path) -> Option<cap_std::fs::File> {
    let inside = if path.is_relative() {
        path.to_path_buf()
    } else if let Ok(inside) = path.strip_prefix(root) {
        inside.to_path_buf()
    } else {
        // Either may be spelled through a link or a short name.
        let (root, path) = (root.canonicalize().ok()?, path.canonicalize().ok()?);
        path.strip_prefix(&root).ok()?.to_path_buf()
    };
    let folder = Dir::open_ambient_dir(root, cap_std::ambient_authority()).ok()?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // Opening a FIFO must not wait for a writer. It does nothing to a regular file.
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = folder.open_with(&inside, &options).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// Why a file was not read.
enum Unread {
    OverLimit,
    Io(std::io::Error),
}

impl From<std::io::Error> for Unread {
    fn from(error: std::io::Error) -> Self {
        Unread::Io(error)
    }
}

/// The content of `file`, taken off the bytes `left` unless it is binary and not `chosen`.
fn read(
    mut file: cap_std::fs::File,
    chosen: bool,
    left: &mut u64,
) -> Result<ArtefactContent, Unread> {
    let mut bytes = Vec::new();
    file.by_ref()
        .take(LOOKED_AT as u64)
        .read_to_end(&mut bytes)?;
    if looks_binary(&bytes) && !chosen {
        return Ok(ArtefactContent::BinaryNotRead);
    }
    // One byte past what is left tells a file that ends there from one that goes on.
    let more = (*left).saturating_add(1).saturating_sub(bytes.len() as u64);
    file.take(more).read_to_end(&mut bytes)?;
    *left = left
        .checked_sub(bytes.len() as u64)
        .ok_or(Unread::OverLimit)?;
    Ok(ArtefactContent::Whole(bytes))
}

/// The name to share the artefact `index` under: its own when that is a plain file name on every
/// system and not used yet, else one made from its place in the list, as the redaction pass makes
/// one for a name that holds a secret.
fn shared_name(index: usize, given: &str, used: &mut BTreeSet<String>) -> String {
    let lower = given.to_ascii_lowercase();
    if portable(given) && !lower.starts_with("artefact-") && used.insert(lower) {
        return given.to_string();
    }
    match given.rsplit_once('.') {
        Some((_, extension))
            if (1..=8).contains(&extension.len())
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric()) =>
        {
            made_name(index, Some(extension))
        }
        _ => made_name(index, None),
    }
}

/// Whether `name` is one plain file name on Windows, macOS and Linux alike, spelled one way only
/// (so letters outside ASCII, which have several spellings, are not).
pub(super) fn portable(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    let device = matches!(stem.as_str(), "con" | "nul" | "prn" | "aux")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    (1..=120).contains(&name.len())
        && !device
        && !name.starts_with(['.', ' '])
        && !name.ends_with(['.', ' '])
        && name
            .bytes()
            .all(|byte| matches!(byte, b' '..=b'~') && !b"/\\:*?\"<>|".contains(&byte))
}
