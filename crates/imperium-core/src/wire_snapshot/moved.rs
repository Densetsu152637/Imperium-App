//! What a hand-over with files (session move) adds to the wire snapshot: the commit home keeps
//! to merge against, the far workspace, and the commits that go back from it. Commit dates are
//! fixed throughout, so repeating a step after a crash gives the same commit ids.

use std::collections::BTreeSet;
use std::path::Path;

use super::*;
use crate::checkpoints::HashCache;

/// A commit of this computer's own with a fixed date.
pub(super) fn fixed_commit(
    top: &Path,
    tree: &str,
    parent: Option<&str>,
    message: &str,
) -> Result<String, String> {
    let mut git = command(top);
    git.args(["commit-tree", "--no-gpg-sign", "-m", message]);
    if let Some(parent) = parent {
        git.args(["-p", parent]);
    }
    git.arg(tree);
    for who in ["AUTHOR", "COMMITTER"] {
        git.env(format!("GIT_{who}_NAME"), "Imperium")
            .env(format!("GIT_{who}_EMAIL"), "imperium@localhost")
            .env(format!("GIT_{who}_DATE"), "@0 +0000");
    }
    run(&mut git).map(|out| text(&out))
}

/// The commit on `snapshot.base` that holds the files as the other computer got them, with the
/// files left out as the base has them: what its changes are replayed and merged against. Kept
/// at `<namespace>/base`, so it outlives a rewritten history.
pub(crate) fn kept_base(
    top: &Path,
    scratch: &Path,
    snapshot: &Snapshot,
    namespace: &str,
) -> Result<String, String> {
    let name = namespaced(top, namespace, "base")?;
    let scratch = Scratch::new(scratch)?;
    let (mut files, _) = tree_files(top, &snapshot.base)?;
    let (wire, _) = tree_files(top, &snapshot.commit)?;
    let left: HashSet<&str> = snapshot.left_out.iter().map(|l| l.path.as_str()).collect();
    files.retain(|path, _| wire.contains_key(path) || left.contains(path.as_str()));
    files.extend(wire);
    let tree = checkpoints::write_tree(top, &files, &scratch.path().join("index"))?;
    let commit = fixed_commit(
        top,
        &tree,
        Some(&snapshot.base),
        "Imperium hand-over: what was sent",
    )?;
    run(command(top).args(["update-ref", &name, &commit]))?;
    Ok(commit)
}

/// Makes a repository in the new workspace `dir` from a snapshot's bundle and writes its files.
/// Nothing is written unless every entry is safe. Returns the head. Repeatable.
pub(crate) fn unpack(dir: &Path, bundle: &Path) -> Result<String, String> {
    let header = pack_scan::header(bundle)?;
    let [(head, _)] = header.heads.as_slice() else {
        return Err("the files' bundle does not have one head".into());
    };
    let done = run(command(dir).args(["rev-parse", "--verify", "--quiet", "refs/heads/main"]));
    if dir.join(".git").is_dir() && done.is_ok() {
        return Ok(head.clone());
    }
    let format = if head.len() == 64 { "sha256" } else { "sha1" };
    run(command(dir)
        .args(["init", "--quiet"])
        .arg(format!("--object-format={format}")))?;
    run(command(dir).args(["config", "core.autocrlf", "false"]))?;
    pack_scan::unbundle(dir, bundle)?;
    let (files, odd) = tree_files(dir, head)?;
    if !odd.is_empty() {
        return Err("a file name sent is not safe".into());
    }
    for (path, entry) in &files {
        let link =
            entry.mode == "120000" && link_leads_out(path, &checkpoints::blob(dir, &entry.sha)?);
        if bad_name(path) || link || !["100644", "100755", "120000"].contains(&entry.mode.as_str())
        {
            return Err(format!("{path}: it is not safe to write here"));
        }
    }
    for (path, entry) in &files {
        checkpoints::write_file(dir, path, entry)?;
    }
    run(command(dir).args(["read-tree", head]))?;
    run(command(dir).args(["update-ref", "refs/heads/main", head]))?;
    run(command(dir).args(["symbolic-ref", "HEAD", "refs/heads/main"]))?;
    Ok(head.clone())
}

/// Why the far side's new entry at `path` does not go back.
fn stays(
    top: &Path,
    path: &str,
    entry: &Entry,
    left_out: &BTreeSet<String>,
    known: Known<'_>,
) -> Result<bool, String> {
    let folded = path.to_lowercase();
    if bad_name(path)
        || usually_secret(path)
        || left_out
            .iter()
            .any(|left| overlaps(&left.to_lowercase(), &folded))
        || !["100644", "100755", "120000"].contains(&entry.mode.as_str())
    {
        return Ok(true);
    }
    if sizes(top, std::iter::once(entry.sha.as_str()))?
        .first()
        .is_none_or(|size| *size > Limits::default().max_file_bytes)
    {
        return Ok(true);
    }
    let body = checkpoints::blob(top, &entry.sha)?;
    Ok(certain_in(&body, known).is_some()
        || (entry.mode == "120000" && link_leads_out(path, &body)))
}

/// Whether the commits after `wire` up to `head` can go back one by one: one line, and none of
/// them holds a file that stays.
fn line_is_returnable(
    top: &Path,
    wire: &str,
    head: &str,
    left_out: &BTreeSet<String>,
    known: Known<'_>,
) -> Result<bool, String> {
    let range = format!("{wire}..{head}");
    let listed = text(&run(command(top).args([
        "rev-list",
        "--reverse",
        "--parents",
        &range,
        "--",
    ]))?);
    let mut previous = wire.to_string();
    for line in listed.lines() {
        let mut ids = line.split(' ');
        let (Some(commit), Some(parent), None) = (ids.next(), ids.next(), ids.next()) else {
            return Ok(false);
        };
        if parent != previous {
            return Ok(false);
        }
        for change in changes(top, parent, commit)? {
            let folded = change.path.to_lowercase();
            if left_out
                .iter()
                .any(|l| overlaps(&l.to_lowercase(), &folded))
            {
                return Ok(false);
            }
            if let Some(new) = &change.new
                && stays(top, &change.path, new, left_out, known)?
            {
                return Ok(false);
            }
        }
        previous = commit.to_string();
    }
    Ok(previous == head)
}

/// Writes what the far workspace did since `wire` to `bundle`: its own commits, plus one for
/// uncommitted work. Files that hold secrets, were never sent or are not safe stay behind.
/// `None` when nothing goes back. Returns the head.
pub(crate) fn pack_back(
    top: &Path,
    scratch: &Path,
    bundle: &Path,
    wire: &str,
    left_out: &BTreeSet<String>,
    known: Known<'_>,
) -> Result<Option<String>, String> {
    if !is_object_id(wire) {
        return Err("not a commit id".into());
    }
    let holder = Scratch::new(scratch)?;
    let index = holder.path().join("index");
    let head = text(&run(command(top).args([
        "rev-parse",
        "--verify",
        "HEAD^{commit}",
    ]))?);
    let from = if line_is_returnable(top, wire, &head, left_out, known)? {
        head
    } else {
        wire.to_string()
    };
    let (base, _) = tree_files(top, &from)?;
    let mut now = merge::snapshot(top, &index)?.files;
    let paths: BTreeSet<String> = now.keys().chain(base.keys()).cloned().collect();
    for path in paths {
        let new = now.get(&path);
        if new == base.get(&path) {
            continue;
        }
        if let Some(new) = new
            && stays(top, &path, new, left_out, known)?
        {
            match base.get(&path) {
                Some(old) => {
                    now.insert(path, old.clone());
                }
                None => {
                    now.remove(&path);
                }
            }
        }
    }
    let tip = if now == base {
        from
    } else {
        let tree = checkpoints::write_tree(top, &now, &index)?;
        fixed_commit(
            top,
            &tree,
            Some(&from),
            "Imperium hand-over: uncommitted work",
        )?
    };
    let _ = std::fs::remove_file(bundle);
    if tip == wire {
        return Ok(None);
    }
    let name = "refs/imperium/handover/return/head";
    run(command(top).args(["update-ref", name, &tip]))?;
    run(command(top)
        .args(["bundle", "create"])
        .arg(bundle)
        .arg(name)
        .arg(format!("^{wire}")))?;
    pack_scan::scan_bundle(top, bundle, scratch, known)?;
    Ok(Some(tip))
}

/// The files of `commit`, for comparing with [`crate::checkpoints::working_files`].
pub(crate) fn unchanged_since(top: &Path, commit: &str) -> Result<BTreeSet<String>, String> {
    let (files, _) = tree_files(top, commit)?;
    let now = checkpoints::working_files(top, &mut HashCache::default())?;
    Ok(files
        .into_iter()
        .filter(|(path, entry)| now.get(path) == Some(entry))
        .map(|(path, _)| path)
        .collect())
}

#[cfg(test)]
mod tests;
