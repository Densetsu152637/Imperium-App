//! `move_text`: moves or copies whole lines, named by the exact text of their first and last
//! line, before or after an anchor line of the same or another text file. The model never sends
//! the lines themselves, so the bytes that arrive are the bytes that were there.
//!
//! The caller says what it last saw of both files ([`file_digest`]); a file that differs, or
//! that it never saw, is not touched.

use std::hash::{Hash, Hasher};
use std::ops::Range;

use tokio::io::AsyncReadExt;

use crate::files::{open_checked, replace_contents};
use crate::syntax_note::syntax_note;
use crate::{Invocation, ToolError, Workspace, file_locks, remote_files};

/// Lines of context shown around each changed place.
const CONTEXT: usize = 2;

/// A digest of a file's bytes, to tell whether it changed. Held in memory only.
pub(crate) fn text_digest(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// The digest of the file at `path` as it is now; `None` when it cannot be read.
pub async fn file_digest(workspace: &Workspace, path: &str) -> Option<u64> {
    let bytes = if workspace.runtime().is_some() {
        remote_files::read_bytes(workspace, path).await.ok()?
    } else {
        let full = workspace.resolve(path).ok()?;
        tokio::fs::read(full).await.ok()?
    };
    Some(text_digest(&bytes))
}

struct Request<'a> {
    source: &'a str,
    first: &'a str,
    last: &'a str,
    anchor: &'a str,
    target: &'a str,
    after: bool,
    copy: bool,
}

/// The new contents, and where the block went.
struct Plan {
    /// The source's new text; `None` when it is not written (a copy, or one file).
    source: Option<String>,
    target: String,
    count: usize,
    /// Lines of the target (0-based) the block now holds.
    placed: Range<usize>,
    /// Line of the source (0-based) the block was taken from.
    taken: usize,
}

fn bare(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// The one line of `lines` that reads exactly `wanted`.
fn find(lines: &[&str], wanted: &str, what: &str, path: &str) -> Result<usize, ToolError> {
    let mut found = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| bare(line) == wanted);
    match (found.next(), found.next()) {
        (Some((index, _)), None) => Ok(index),
        (None, _) => Err(ToolError::Invalid(format!(
            "{what} is not a line of {path}; nothing was changed"
        ))),
        _ => Err(ToolError::Invalid(format!(
            "{what} is on more than one line of {path}; choose a unique line; nothing was changed"
        ))),
    }
}

/// `target_text` is `None` when the target is the source.
fn plan(
    request: &Request<'_>,
    source_text: &str,
    target_text: Option<&str>,
) -> Result<Plan, ToolError> {
    let from: Vec<&str> = source_text.split_inclusive('\n').collect();
    let first = find(&from, request.first, "first_line", request.source)?;
    let last = find(&from, request.last, "last_line", request.source)?;
    if last < first {
        return Err(ToolError::Invalid(
            "last_line comes before first_line; nothing was changed".into(),
        ));
    }
    let same = target_text.is_none();
    let destination = target_text.unwrap_or(source_text);
    let mut to: Vec<&str> = destination.split_inclusive('\n').collect();
    let anchor = find(&to, request.anchor, "anchor_line", request.target)?;
    if same && (first..=last).contains(&anchor) {
        return Err(ToolError::Invalid(
            "anchor_line is inside the block; nothing was changed".into(),
        ));
    }
    let block: Vec<&str> = from[first..=last].to_vec();
    let mut at = anchor + usize::from(request.after);
    let mut remaining = from.clone();
    if !request.copy {
        remaining.drain(first..=last);
        if same {
            to.drain(first..=last);
            if anchor > last {
                at -= block.len();
            }
        }
    }
    let eol = if destination.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut target: String = to[..at].concat();
    let mut moved = block.concat();
    // The only bytes ever added: one terminator where the anchor line or the block has none.
    if !target.is_empty() && !target.ends_with('\n') {
        target.push_str(eol);
    } else if at < to.len() && !moved.ends_with('\n') {
        moved.push_str(eol);
    }
    target.push_str(&moved);
    target.push_str(&to[at..].concat());
    Ok(Plan {
        source: (!request.copy && !same).then(|| remaining.concat()),
        target,
        count: block.len(),
        placed: at..at + block.len(),
        taken: first,
    })
}

fn around(out: &mut String, path: &str, text: &str, range: Range<usize>) {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let start = range.start.saturating_sub(CONTEXT).min(lines.len());
    let end = (range.end + CONTEXT).min(lines.len());
    out.push_str(&format!("\n{path}:\n"));
    let edge = |index: usize| index < range.start + CONTEXT || index + CONTEXT >= range.end;
    for (index, line) in lines.iter().enumerate().take(end).skip(start) {
        // A long block is not sent back: only its ends.
        if edge(index) {
            out.push_str(&format!("{:>6}\t{}\n", index + 1, bare(line)));
        }
    }
}

/// The answer: what happened on the first line (all that a caller that may not read the files
/// is shown), then the lines around both places.
fn answer(request: &Request<'_>, plan: &Plan, source_old: &str, target_old: &str) -> String {
    let verb = if request.copy { "copied" } else { "moved" };
    let mut out = format!(
        "{verb} {} lines from {} to {}",
        plan.count, request.source, request.target
    );
    around(&mut out, request.target, &plan.target, plan.placed.clone());
    if let Some(source) = &plan.source {
        around(&mut out, request.source, source, plan.taken..plan.taken);
    }
    let notes = [
        syntax_note(request.target, target_old, &plan.target),
        plan.source
            .as_deref()
            .and_then(|new| syntax_note(request.source, source_old, new)),
    ];
    for note in notes.into_iter().flatten() {
        out.push_str(&note);
        out.push('\n');
    }
    out.push_str("Imports, indentation and references were not changed.\n");
    out
}

fn checked(bytes: Vec<u8>, expected: Option<u64>, path: &str) -> Result<String, ToolError> {
    match expected {
        None => Err(ToolError::Invalid(format!(
            "read {path} with read_file first; nothing was changed"
        ))),
        Some(digest) if digest != text_digest(&bytes) => Err(ToolError::Invalid(format!(
            "{path} changed since you last read or wrote it; read it again; nothing was changed"
        ))),
        Some(_) => String::from_utf8(bytes)
            .map_err(|_| ToolError::Invalid(format!("{path} is not UTF-8 text"))),
    }
}

/// Runs a [`Invocation::MoveText`]. `source_seen` and `target_seen` are the digests of the two
/// files when the caller last read or wrote them.
pub async fn move_text(
    workspace: &Workspace,
    call: &Invocation,
    source_seen: Option<u64>,
    target_seen: Option<u64>,
) -> Result<String, ToolError> {
    let Invocation::MoveText {
        source,
        first_line,
        last_line,
        target,
        anchor_line,
        after,
        copy,
    } = call
    else {
        return Err(ToolError::Invalid("not a move_text call".into()));
    };
    let request = Request {
        source,
        first: first_line,
        last: last_line,
        anchor: anchor_line,
        target,
        after: *after,
        copy: *copy,
    };
    if workspace.runtime().is_some() {
        remote(workspace, &request, source_seen, target_seen).await
    } else {
        local(workspace, &request, source_seen, target_seen).await
    }
}

fn one_file_refusal(source: &str, target: &str) -> ToolError {
    ToolError::Invalid(format!(
        "{source} and {target} are one file; move the lines within one of the two names"
    ))
}

/// Whether two paths reach one file, whatever the names.
fn one_file(a: &std::path::Path, b: &std::path::Path) -> std::io::Result<bool> {
    same_file::is_same_file(a, b)
}

async fn remote(
    workspace: &Workspace,
    request: &Request<'_>,
    source_seen: Option<u64>,
    target_seen: Option<u64>,
) -> Result<String, ToolError> {
    let (source, target) = (request.source, request.target);
    let source_old = checked(
        remote_files::read_bytes(workspace, source).await?,
        source_seen,
        source,
    )?;
    let same =
        workspace.resolve_remote(source, false)? == workspace.resolve_remote(target, false)?;
    let target_old = if same {
        source_old.clone()
    } else {
        checked(
            remote_files::read_bytes(workspace, target).await?,
            target_seen,
            target,
        )?
    };
    let plan = plan(request, &source_old, (!same).then_some(target_old.as_str()))?;
    // As in `local`: two names of one file would take the second write over the first.
    if !same && plan.source.is_some() && remote_files::same_file(workspace, source, target).await? {
        return Err(one_file_refusal(source, target));
    }
    // A write can fail after it cut the file short, so a failed one is written back too.
    if let Err(error) = remote_files::write(workspace, target, plan.target.as_bytes()).await {
        return Err(restored(workspace, &[(target, &target_old)], error).await);
    }
    if let Some(new) = &plan.source
        && let Err(error) = remote_files::write(workspace, source, new.as_bytes()).await
    {
        let old = [(source, &source_old), (target, &target_old)];
        return Err(restored(workspace, &old, error).await);
    }
    Ok(answer(request, &plan, &source_old, &target_old))
}

/// Writes each file's old text back after `error`, naming those that may now be damaged.
async fn restored(workspace: &Workspace, old: &[(&str, &String)], error: ToolError) -> ToolError {
    let mut damaged = Vec::new();
    for (path, text) in old {
        if remote_files::write(workspace, path, text.as_bytes())
            .await
            .is_err()
        {
            damaged.push(*path);
        }
    }
    if damaged.is_empty() {
        error
    } else {
        ToolError::Io(format!(
            "{error}; {} may be damaged: the old text could not be written back",
            damaged.join(", ")
        ))
    }
}

async fn local(
    workspace: &Workspace,
    request: &Request<'_>,
    source_seen: Option<u64>,
    target_seen: Option<u64>,
) -> Result<String, ToolError> {
    let (source, target) = (request.source, request.target);
    let io_error = |error: std::io::Error| ToolError::Io(format!("{source}: {error}"));
    // A copy only reads its source.
    let resolve_source = || {
        if request.copy {
            workspace.resolve(source)
        } else {
            workspace.resolve_writable(source)
        }
    };
    let from = resolve_source()?;
    let to = workspace.resolve_writable(target)?;
    let keys = [
        file_locks::key_for(&from).map_err(io_error)?,
        file_locks::key_for(&to).map_err(io_error)?,
    ];
    let _locks = file_locks::lock_many(&keys).await;
    if resolve_source()? != from || workspace.resolve_writable(target)? != to {
        return Err(ToolError::Io(format!(
            "{source}: the file changed its place; try again"
        )));
    }
    let same = file_locks::same_place(&from, &to);
    let source_old = checked(
        tokio::fs::read(&from).await.map_err(io_error)?,
        source_seen,
        source,
    )?;
    let mut target_file = open_checked(workspace, target, &to, false).await?;
    let mut bytes = Vec::new();
    target_file
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| ToolError::Io(format!("{target}: {error}")))?;
    let target_old = if same {
        source_old.clone()
    } else {
        checked(bytes, target_seen, target)?
    };
    let plan = plan(request, &source_old, (!same).then_some(target_old.as_str()))?;
    if plan.source.is_some() {
        crate::project_hooks::before_write(&from);
    }
    crate::project_hooks::before_write(&to);
    // Both are opened before either is written.
    let mut source_file = match plan.source {
        Some(_) => Some(open_checked(workspace, source, &from, false).await?),
        None => None,
    };
    // Two names of one file (hard links) would take the second write over the first, and the
    // moved lines would be in neither.
    if !same && plan.source.is_some() && one_file(&from, &to).map_err(io_error)? {
        return Err(one_file_refusal(source, target));
    }
    let mut written = replace_contents(&mut target_file, plan.target.as_bytes(), target).await;
    if written.is_ok()
        && let (Some(file), Some(new)) = (source_file.as_mut(), &plan.source)
    {
        written = replace_contents(file, new.as_bytes(), source).await;
        if written.is_err() {
            replace_contents(file, source_old.as_bytes(), source).await?;
        }
    }
    if let Err(error) = written {
        replace_contents(&mut target_file, target_old.as_bytes(), target).await?;
        return Err(error);
    }
    Ok(answer(request, &plan, &source_old, &target_old))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source: &str, target: &str, after: bool, copy: bool) -> Result<Plan, ToolError> {
        let request = Request {
            source: "a",
            first: "one",
            last: "two é",
            anchor: "z",
            target: "b",
            after,
            copy,
        };
        plan(&request, source, Some(target))
    }

    #[test]
    fn the_bytes_arrive_as_they_were() {
        for eol in ["\n", "\r\n"] {
            let source = format!("x{eol}one{eol}two é{eol}y{eol}");
            let moved = run(&source, &format!("z{eol}w{eol}"), true, false).unwrap();
            assert_eq!(moved.target, format!("z{eol}one{eol}two é{eol}w{eol}"));
            assert_eq!(moved.source, Some(format!("x{eol}y{eol}")));
            assert_eq!(moved.count, 2);
        }
    }

    #[test]
    fn one_terminator_is_added_where_a_line_has_none() {
        let copied = run("one\r\ntwo é", "z\r\nw\r\n", false, true).unwrap();
        assert_eq!(copied.target, "one\r\ntwo é\r\nz\r\nw\r\n");
        assert_eq!(copied.source, None);
        let at_end = run("one\ntwo é", "z", true, true).unwrap();
        assert_eq!(at_end.target, "z\none\ntwo é");
    }

    #[test]
    fn a_missing_or_repeated_anchor_is_refused() {
        assert!(run("one\ntwo é\n", "w\n", true, false).is_err());
        assert!(run("one\ntwo é\n", "z\nz\n", true, false).is_err());
        assert!(run("one\none\ntwo é\n", "z\n", true, false).is_err());
    }

    #[tokio::test]
    async fn a_file_changed_or_never_read_is_not_touched() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "one\ntwo\n").unwrap();
        std::fs::write(dir.path().join("b"), "z\n").unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let call = Invocation::parse(
            "move_text",
            r#"{"source":"a","first_line":"two","last_line":"two","target":"b","anchor_line":"z","position":"after"}"#,
        )
        .unwrap();
        let (source, target) = (text_digest(b"one\ntwo\n"), text_digest(b"z\n"));
        let unread = move_text(&workspace, &call, None, Some(target)).await;
        assert!(unread.is_err());
        let stale = move_text(&workspace, &call, Some(source), Some(source)).await;
        assert!(stale.is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b")).unwrap(),
            "z\n"
        );
        move_text(&workspace, &call, Some(source), Some(target))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a")).unwrap(),
            "one\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b")).unwrap(),
            "z\ntwo\n"
        );
    }

    #[tokio::test]
    async fn a_move_between_two_names_of_one_file_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "one\ntwo\nz\n").unwrap();
        std::fs::hard_link(dir.path().join("a"), dir.path().join("b")).unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let call = Invocation::parse(
            "move_text",
            r#"{"source":"a","first_line":"one","last_line":"one","target":"b","anchor_line":"z","position":"after"}"#,
        )
        .unwrap();
        let seen = Some(text_digest(b"one\ntwo\nz\n"));
        assert!(move_text(&workspace, &call, seen, seen).await.is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a")).unwrap(),
            "one\ntwo\nz\n"
        );
    }

    /// The writes under `.0`: other tests share the hook list.
    struct Told(String, std::sync::Mutex<Vec<std::path::PathBuf>>);

    impl crate::ProjectHook for Told {
        fn before_write(&self, path: &std::path::Path) {
            if path.to_string_lossy().contains(&self.0) {
                self.1.lock().unwrap().push(path.to_path_buf());
            }
        }
        fn command_started(&self, _: &std::path::Path) {}
        fn command_ended(&self, _: &std::path::Path) {}
    }

    #[tokio::test]
    async fn the_hooks_hear_of_both_files_of_a_move() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "one\ntwo\n").unwrap();
        std::fs::write(dir.path().join("b"), "z\n").unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let name = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let told = std::sync::Arc::new(Told(name, std::sync::Mutex::default()));
        crate::add_project_hook(told.clone());
        let call = Invocation::parse(
            "move_text",
            r#"{"source":"a","first_line":"two","last_line":"two","target":"b","anchor_line":"z","position":"after"}"#,
        )
        .unwrap();
        let (source, target) = (text_digest(b"one\ntwo\n"), text_digest(b"z\n"));
        move_text(&workspace, &call, Some(source), Some(target))
            .await
            .unwrap();
        let told = told.1.lock().unwrap();
        for file in ["a", "b"] {
            assert!(told.iter().any(|path| path.ends_with(file)), "{file}");
        }
    }
}
