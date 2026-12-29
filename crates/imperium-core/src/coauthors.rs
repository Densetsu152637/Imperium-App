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
    let paths = names
        .split(|b| *b == 0)
        .filter_map(|path| std::str::from_utf8(path).ok());
    Credits::collect(journal, root, paths, mode)
}
