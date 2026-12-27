//! A server's edits, turned into whole-file texts for the user to review. Nothing is written.

use std::path::Path;

use imperium_protocol::methods::LangFileEdit;
use serde_json::Value;

const MAX_FILE: u64 = 4 * 1024 * 1024;
/// The most files one edit may change, and the most their new texts may hold together.
const MAX_FILES: usize = 50;
const MAX_TOTAL: usize = 4 * 1024 * 1024;

fn offset(text: &str, position: &Value) -> Option<usize> {
    let line = usize::try_from(position["line"].as_u64()?).ok()?;
    let column = usize::try_from(position["character"].as_u64()?).ok()?;
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(at) => start += at + 1,
            None => return Some(text.len()),
        }
    }
    let mut units = 0;
    for (at, character) in text[start..].char_indices() {
        if units >= column || character == '\n' || character == '\r' {
            return Some(start + at);
        }
        units += character.len_utf16();
    }
    Some(text.len())
}

/// `text` with the protocol's text edits applied; `None` when they overlap or are malformed.
pub(super) fn apply(text: &str, edits: &[Value]) -> Option<String> {
    let mut spans = edits
        .iter()
        .map(|edit| {
            let start = offset(text, &edit["range"]["start"])?;
            let end = offset(text, &edit["range"]["end"])?;
            Some((start, end, edit["newText"].as_str()?))
        })
        .collect::<Option<Vec<_>>>()?;
    spans.sort_by_key(|span| (span.0, span.1));
    let mut out = String::new();
    let mut from = 0;
    for (start, end, new) in spans {
        if start < from || end < start {
            return None;
        }
        out.push_str(&text[from..start]);
        out.push_str(new);
        from = end;
    }
    out.push_str(&text[from..]);
    Some(out)
}

/// The names a server's edit is offered unticked for, whatever `files.write` says of the file.
fn guarded(root: &Path, path: &Path) -> bool {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative.components().any(|part| {
        let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        name.starts_with(".env")
            || [
                ".git",
                ".imperium",
                ".claude",
                ".codex",
                "agents.md",
                "claude.md",
            ]
            .contains(&name.as_str())
    })
}

/// The files a `WorkspaceEdit` would change, and what of it is refused.
///
/// `buffer` is the open file and the editor's text of it, which the server's positions refer to.
pub(super) fn workspace_edit(
    root: &Path,
    edit: &Value,
    buffer: Option<(&Path, &str)>,
) -> (Vec<LangFileEdit>, Vec<String>) {
    let mut changes: Vec<(&str, &Value)> = Vec::new();
    let mut refused = Vec::new();
    for (uri, edits) in edit["changes"].as_object().into_iter().flatten() {
        changes.push((uri, edits));
    }
    for change in edit["documentChanges"].as_array().into_iter().flatten() {
        match change["textDocument"]["uri"].as_str() {
            Some(uri) => changes.push((uri, &change["edits"])),
            None => refused.push("creating, renaming and deleting files is not offered".into()),
        }
    }
    let mut files = Vec::new();
    if changes.len() > MAX_FILES {
        refused.push(format!(
            "an edit of more than {MAX_FILES} files is not offered"
        ));
        return (files, refused);
    }
    let mut total = 0;
    for (uri, edits) in changes {
        let path = imperium_lsp::from_uri(uri).filter(|path| imperium_lsp::inside(root, path));
        let Some(path) = path else {
            refused.push("an edit outside the project folder was dropped".into());
            continue;
        };
        let small =
            std::fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_FILE);
        let text = match buffer {
            Some((open, text)) if open == path => Some(text.to_owned()),
            _ => small.then(|| std::fs::read_to_string(&path).ok()).flatten(),
        };
        let new = text
            .zip(edits.as_array())
            .and_then(|(text, edits)| apply(&text, edits));
        match new {
            Some(text) if total + text.len() <= MAX_TOTAL => {
                total += text.len();
                files.push(LangFileEdit {
                    harness_or_secret: guarded(root, &path),
                    path: path.to_string_lossy().into_owned(),
                    base_hash: None,
                    text,
                });
            }
            Some(_) => refused.push("an edit of more than 4 MiB is not offered".into()),
            None => refused.push(format!("{} could not be edited", path.display())),
        }
    }
    (files, refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_apply_in_order_and_an_outside_file_is_refused() {
        let at = |line: u64, a: u64, b: u64, new: &str| {
            serde_json::json!({"range": {"start": {"line": line, "character": a},
                "end": {"line": line, "character": b}}, "newText": new})
        };
        let edits = [at(1, 0, 1, "Z"), at(0, 0, 1, "Y")];
        assert_eq!(apply("ab\ncd", &edits).as_deref(), Some("Yb\nZd"));
        let root = std::env::temp_dir().join("lang-edits-root");
        let edit = serde_json::json!({"changes": {"file:///etc/passwd": []}});
        let (files, refused) = workspace_edit(&root, &edit, None);
        assert!(files.is_empty());
        assert_eq!(refused.len(), 1);
    }

    #[test]
    fn a_rename_is_refused_the_rest_kept_and_too_many_files_refused_whole() {
        let root = std::env::temp_dir().join(format!("lang-edits-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let uri = imperium_lsp::to_uri(&file);
        let edit = serde_json::json!({"documentChanges": [
            {"kind": "rename", "oldUri": uri, "newUri": uri},
            {"textDocument": {"uri": uri}, "edits": []},
        ]});
        let (files, refused) = workspace_edit(&root, &edit, None);
        assert_eq!((files.len(), refused.len()), (1, 1));
        let many: serde_json::Map<String, Value> = (0..51)
            .map(|n| (format!("file:///f{n}"), serde_json::json!([])))
            .collect();
        let (files, refused) = workspace_edit(&root, &serde_json::json!({"changes": many}), None);
        assert!(files.is_empty());
        assert_eq!(refused.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
