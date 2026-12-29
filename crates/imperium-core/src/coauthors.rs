//! Restrict attribution to the staged changes included in this specific commit.
use crate::safe_git;
use imperium_config::CommitCoauthors;
use imperium_engine::coauthors::Credits;
use std::path::Path;

/// Match only paths staged for the requested commit. Missing evidence leaves its message alone.
pub(crate) fn staged(
    root: &Path,
    journal: &Path,
    mode: CommitCoauthors,
    selected: &[String],
) -> Credits {
    let mut cmd = safe_git::command(root);
    cmd.args([
        "diff",
        "--cached",
        "--name-only",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--",
    ])
    .args(selected);
    let Ok(names) = safe_git::run(&mut cmd) else {
        return Credits::default();
    };
    // The tool recorded working-tree bytes. If the index differs, those bytes cannot
    // establish who wrote the staged version. Ask Git so clean filters and CRLF are respected.
    let mut diff = safe_git::command(root);
    diff.args([
        "diff",
        "--name-only",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--",
    ])
    .args(selected);
    let Ok(uncommitted) = safe_git::run(&mut diff) else {
        return Credits::default();
    };
    let unstaged: std::collections::BTreeSet<_> = uncommitted.split(|b| *b == 0).collect();
    let paths = names
        .split(|b| *b == 0)
        .filter(|path| !unstaged.contains(*path))
        .filter_map(|path| std::str::from_utf8(path).ok());
    Credits::collect(journal, root, paths, mode)
}
