//! Per-session proof of local edits for Git coauthor trailers. Records live beside agent state,
//! so writer recovery uses the same evidence. Names are validated again on read.
mod labels;
#[cfg(test)]
mod tests;

use imperium_config::CommitCoauthors as Mode;
use imperium_tools::edit_credit::{self, Change};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use labels::{label, trailer};

#[derive(Serialize, Deserialize)]
struct Edit {
    digest: Vec<u8>,
    authors: BTreeSet<String>,
    mode: Mode,
}

fn record(dir: &Path, path: &Path) -> Option<PathBuf> {
    let full = fs::canonicalize(path).ok()?;
    let key: String = Sha256::digest(full.as_os_str().as_encoded_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(dir.join(key))
}

fn load(path: &Path) -> Option<Edit> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn save(path: &Path, edit: Edit) -> io::Result<()> {
    let Some(dir) = path.parent() else {
        return Ok(());
    };
    fs::create_dir_all(dir)?;
    let nonce =
        getrandom::u64().map_err(|_| io::Error::other("no temporary name for edit record"))?;
    let temp = path.with_extension(format!("{nonce:x}.tmp"));
    let bytes = serde_json::to_vec(&edit)?;
    let mut file = fs::File::create_new(&temp)?;
    let result = (|| {
        io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn note(path: &Path, change: Change<'_>, text: &str, model: Option<&str>, mode: Mode) {
    if mode == Mode::Off {
        if let Err(error) = fs::remove_file(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not clear disabled commit attribution");
        }
        return;
    }
    // Only incremental edits of the exact preceding version keep earlier contributors.
    let mut authors = match change {
        Change::Edit(before) => load(path)
            .filter(|edit| edit.digest == Sha256::digest(before).as_slice())
            .map(|edit| edit.authors)
            .unwrap_or_default(),
        Change::Replace => BTreeSet::new(),
    };
    if mode == Mode::Models {
        authors.extend(model.map(str::to_owned));
    } else {
        authors.clear();
    }
    let edit = Edit {
        digest: Sha256::digest(text).to_vec(),
        authors,
        mode,
    };
    if let Err(error) = save(path, edit) {
        tracing::warn!(%error, "could not save commit attribution");
    }
}

fn directory(journal: &Path) -> PathBuf {
    crate::agents_dir(journal).join("commit-edits")
}

/// Bind successful writes to the model responsible for this one tool call.
pub(crate) async fn observe<T>(
    journal: &Path,
    model: &str,
    mode: Mode,
    call: impl Future<Output = T>,
) -> T {
    let dir = directory(journal);
    let public = label(model);
    edit_credit::observe(
        Box::new(move |path, change, text| {
            if let Some(key) = record(&dir, path) {
                note(&key, change, text, public.as_deref(), mode);
            }
        }),
        call,
    )
    .await
}

/// Evidence for a single commit. Drop on failure so a retry can still credit these edits.
#[derive(Default)]
pub struct Credits {
    records: Vec<PathBuf>,
    names: BTreeSet<String>,
}

impl Credits {
    /// Collect edits in this commit under the current preference, respecting earlier opt-outs.
    pub fn collect<'a>(
        journal: &Path,
        root: &Path,
        paths: impl Iterator<Item = &'a str>,
        mode: Mode,
    ) -> Self {
        let dir = directory(journal);
        let mut credits = Self::default();
        if !dir.is_dir() {
            return credits;
        }
        for relative in paths.filter(|s| !s.is_empty()) {
            let file = root.join(relative);
            let Some(key) = record(&dir, &file) else {
                continue;
            };
            let Some(edit) = load(&key) else { continue };
            credits.records.push(key);
            if mode == Mode::Off || edit.mode == Mode::Off || !matches_file(&file, &edit.digest) {
                continue;
            }
            if mode == Mode::Imperium {
                credits.names.insert("Imperium".into());
            } else {
                credits
                    .names
                    .extend(edit.authors.iter().filter_map(|s| label(s)));
            }
        }
        credits
    }

    /// Preserve the author's text and existing trailer block, adding only missing identities.
    #[must_use]
    pub fn message(&self, original: &str) -> String {
        let body = original.trim_end();
        let normalized = body.replace("\r\n", "\n");
        let block = normalized
            .rsplit_once("\n\n")
            .map(|(_, block)| block)
            .unwrap_or("");
        let mut trailers = !block.is_empty()
            && block.lines().all(|line| {
                line.starts_with([' ', '\t'])
                    || line.split_once(':').is_some_and(|(key, _)| {
                        !key.is_empty()
                            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
            });
        let mut message = original.to_owned();
        for name in &self.names {
            let line = trailer(name);
            let identity = line
                .split_once(':')
                .map(|(_, value)| value.trim())
                .unwrap_or("");
            if original.lines().any(|l| {
                l.split_once(':').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case("Co-authored-by")
                        && v.trim().eq_ignore_ascii_case(identity)
                })
            }) {
                continue;
            }
            message.truncate(message.trim_end().len());
            message.push_str(if trailers { "\n" } else { "\n\n" });
            message.push_str(&line);
            trailers = true;
        }
        message
    }

    /// Retire evidence only after Git created the commit.
    pub fn committed(self) {
        for key in self.records {
            if let Err(error) = fs::remove_file(key)
                && error.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(%error, "could not retire commit attribution");
            }
        }
    }
}

fn matches_file(path: &Path, digest: &[u8]) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut bytes = [0; 8192];
    loop {
        match io::Read::read(&mut file, &mut bytes) {
            Ok(0) => return hash.finalize().as_slice() == digest,
            Ok(n) => hash.update(&bytes[..n]),
            Err(_) => return false,
        }
    }
}

/// Instructions for an authorized shell commit. No commands are intercepted or rewritten.
pub(crate) fn guidance(mode: Mode, model: &str) -> String {
    let identity = match mode {
        Mode::Off => None,
        Mode::Imperium => Some("Imperium".to_owned()),
        Mode::Models => label(model),
    };
    match identity {
        Some(name) => format!(
            "\nWhen authorized to commit via shell, preserve the Git author and existing trailers. \
             If your edits are included, add this trailer once to the final trailer block, \
             separated from the message by a blank line. Never guess contributors.\n{}",
            trailer(&name)
        ),
        None => "\nWhen authorized to commit via shell, preserve the author and trailers and add no automatic coauthors.".into(),
    }
}
