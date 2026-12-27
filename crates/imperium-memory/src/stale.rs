//! Whether what a memory names still exists (docs/17-memory.md). Only paths and sessions are
//! checked; nothing is read, links are not followed and nothing outside the folders is looked at.

use std::path::{Component, Path};

use crate::Entry;
use crate::graph::LinkKind;

/// The most paths checked for one entry, which an agent wrote.
const MAX_PATHS: usize = 20;

/// The paths `entry` names: its `applies-to` paths without wildcards, and the words of its
/// description and body that are clearly relative file paths.
fn named_paths(entry: &Entry) -> Vec<&str> {
    let applies = entry
        .meta
        .links
        .iter()
        .filter(|link| link.kind == LinkKind::AppliesTo)
        .map(|link| link.target.as_str());
    let words = [entry.description.as_str(), entry.body.as_str()]
        .into_iter()
        .flat_map(str::split_whitespace)
        .map(|word| word.trim_matches(|c: char| "`\"'()[]{}<>,;:!?.".contains(c)))
        .filter(|word| {
            word.rsplit_once('/').is_some_and(|(_, file)| {
                file.rsplit_once('.').is_some_and(|(stem, ext)| {
                    !stem.is_empty()
                        && (1..=5).contains(&ext.len())
                        && ext.chars().all(|c| c.is_ascii_alphanumeric())
                })
            })
        });
    applies
        .chain(words)
        .filter(|path| !path.contains(['*', '?', '$', '~', ':', '{']))
        .take(MAX_PATHS)
        .collect()
}

/// True only when `path` is surely not in `folder`: a path that leaves it, a link on the way or
/// an error say nothing.
fn absent(folder: &Path, path: &Path) -> bool {
    let mut at = folder.to_path_buf();
    for part in path.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(part) => at.push(part),
            _ => return false,
        }
        match std::fs::symlink_metadata(&at) {
            Ok(found) if found.file_type().is_symlink() => return false,
            Ok(_) => {}
            Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
        }
    }
    false
}

/// Whether the session of a `derived-from` link is gone from `sessions`, the journals' folder.
fn session_gone(target: &str, sessions: &Path) -> Option<String> {
    let id = target.strip_prefix("session ")?.split('#').next()?.trim();
    let safe = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    (safe && absent(sessions, Path::new(&format!("{id}.jsonl")))).then(|| format!("session {id}"))
}

/// The first thing `entry` names that no longer exists. With no `folders` (no environment, or a
/// remote one) nothing is marked.
pub fn missing(entry: &Entry, folders: &[&Path], sessions: Option<&Path>) -> Option<String> {
    if folders.is_empty() {
        return None;
    }
    let path = named_paths(entry)
        .into_iter()
        .find(|path| folders.iter().all(|folder| absent(folder, Path::new(path))));
    path.map(str::to_string).or_else(|| {
        // A sessions folder that is not there says nothing about one session.
        let sessions = sessions.filter(|folder| folder.is_dir())?;
        entry
            .meta
            .links
            .iter()
            .filter(|link| link.kind == LinkKind::DerivedFrom)
            .find_map(|link| session_gone(&link.target, sessions))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deleted_path_or_session_marks_and_outside_paths_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let sessions = dir.path().join("sessions");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let entry = |body: &str, links: &str| {
            crate::environment::entries(&format!("## a\n_d (project)_\n{links}\n\n{body}\n"))
                .remove(0)
        };
        let found = |entry: &Entry| missing(entry, &[&root], Some(&sessions));
        let named = entry("see `src/lib.rs`", "");
        assert_eq!(found(&named), Some("src/lib.rs".into()));
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        assert_eq!(found(&named), None);
        assert_eq!(
            found(&entry("see ../gone/x.rs and /etc/gone/x.rs", "")),
            None
        );
        assert_eq!(missing(&named, &[], None), None);
        let derived = entry("b", "Links: derived-from session s-1#4");
        assert_eq!(found(&derived), Some("session s-1".into()));
    }
}
