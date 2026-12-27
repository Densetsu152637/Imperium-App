//! The checkpoint packs of an imported bundle, taken into a fork so it can be rewound.
//!
//! A pack is someone else's content. It is checked in a scratch repository before the picked
//! repository is touched, it may only name its own session's checkpoint refs, and it writes
//! nothing there but new `refs/imperium/imported/` refs: HEAD, the index and the branches stay.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use imperium_protocol::methods::CheckpointRepo;
use serde::Deserialize;

use crate::checkpoints::{self, same_folder};
use crate::pack_scan::{self, Scratch};
use crate::safe_git::{self, command, run, text};

/// Where the refs of imported checkpoints are kept: `<bundle id>/<n>` under it.
pub(crate) const IMPORTED_PREFIX: &str = "refs/imperium/imported";

const LISTING: &str = "checkpoints.json";

const NO_PACK: &str = "Rewinding is unavailable: the bundle carries no checkpoint pack.";

/// Where an imported session keeps the packs of its bundle.
pub(crate) fn packs_dir(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir
        .join("sessions")
        .join(format!("{session_id}.packs"))
}

fn pack_name(index: usize) -> String {
    match index {
        0 => "checkpoints.pack".to_string(),
        _ => format!("checkpoints-{index}.pack"),
    }
}

/// Whether the bundle entry `name` belongs to the checkpoint packs.
pub(crate) fn is_pack_entry(name: &str) -> bool {
    name == LISTING
        || name == pack_name(0)
        || name
            .strip_prefix("checkpoints-")
            .and_then(|rest| rest.strip_suffix(".pack"))
            .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Default, Deserialize)]
struct Listing {
    #[serde(default)]
    included: Vec<Included>,
}

#[derive(Deserialize)]
struct Included {
    number: u32,
    repository: usize,
}

/// What a fork takes the checkpoints from and into.
pub(crate) struct Take<'a> {
    pub(crate) data_dir: &'a Path,
    /// The imported session.
    pub(crate) source: &'a str,
    /// The bundle's hash, as this daemon computed it.
    pub(crate) bundle: &'a str,
    /// The session the bundle was made from, as its manifest says.
    pub(crate) source_id: &'a str,
    pub(crate) fork: &'a str,
    pub(crate) journal_offset: u64,
    /// The folder picked for each repository index of the bundle.
    pub(crate) picks: &'a [Option<String>],
    /// The repositories the fork works in.
    pub(crate) repositories: &'a [PathBuf],
}

/// A checked pack and where it goes.
struct Pack {
    top: PathBuf,
    path: PathBuf,
    /// The checkpoint's number, the ref the pack names it by, and its commit.
    heads: Vec<(u32, String, String)>,
}

fn common_dir(folder: &Path) -> Option<PathBuf> {
    let out = run(command(folder).args(["rev-parse", "--git-common-dir"])).ok()?;
    folder.join(text(&out)).canonicalize().ok()
}

/// The fork's repository that `pick` names: `pick` must be the top folder of a working tree of
/// it (the fork's own, or the one its worktree was made from).
fn fork_repository(pick: &str, repositories: &[PathBuf]) -> Result<PathBuf, String> {
    let refused = || format!("{pick} is not the top folder of a repository this fork works in");
    let folder = Path::new(pick);
    let top = safe_git::toplevel(folder).ok_or_else(refused)?;
    if folder.canonicalize().ok() != top.canonicalize().ok() {
        return Err(refused());
    }
    if let Some(own) = repositories.iter().find(|own| same_folder(pick, own)) {
        return Ok(own.clone());
    }
    let common = common_dir(&top).ok_or_else(refused)?;
    repositories
        .iter()
        .find(|own| common_dir(own).as_ref() == Some(&common))
        .cloned()
        .ok_or_else(refused)
}

/// The checkpoint number in `name`, when it is the source session's ref for repository `index`.
fn checkpoint_of(name: &str, source_id: &str, index: usize) -> Option<u32> {
    let rest = name
        .strip_prefix(checkpoints::REF_PREFIX)?
        .strip_prefix('/')?
        .strip_prefix(source_id)?
        .strip_prefix('/')?;
    let (number, k) = match rest.split_once('-') {
        Some((number, k)) => (number, k.parse::<usize>().ok().filter(|k| *k > 0)?),
        None => (rest, 0),
    };
    if k != index || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

/// Everything that can refuse a pack, without writing into `top`.
fn check(
    take: &Take<'_>,
    index: usize,
    numbers: &BTreeSet<u32>,
    top: PathBuf,
) -> Result<Pack, String> {
    let path = packs_dir(take.data_dir, take.source).join(pack_name(index));
    let header = pack_scan::header(&path)?;
    let mut heads = Vec::new();
    let mut seen = BTreeSet::new();
    for (commit, name) in &header.heads {
        let number = checkpoint_of(name, take.source_id, index)
            .filter(|number| numbers.contains(number) && seen.insert(*number))
            .ok_or_else(|| {
                format!("the checkpoint pack names a ref that is not the session's: {name:?}")
            })?;
        heads.push((number, name.clone(), commit.clone()));
    }
    if heads.is_empty() {
        return Err("the checkpoint pack names no checkpoint".into());
    }
    for id in &header.prerequisites {
        let commit = format!("{id}^{{commit}}");
        if run(command(&top).args(["cat-file", "-e", &commit])).is_err() {
            return Err(format!(
                "{} lacks commit {id}, which the checkpoints build on",
                top.display()
            ));
        }
    }
    let scratch = Scratch::new(&take.data_dir.join("pack-scratch"))?;
    let unpacked = pack_scan::unbundled(&top, &path, &scratch)
        .map_err(|error| format!("the checkpoint pack is damaged: {error}"))?;
    for (_, _, commit) in &heads {
        let kind = run(command(&unpacked).args(["cat-file", "-t", commit]))?;
        if text(&kind) != "commit" {
            return Err("the checkpoint pack names something that is not a commit".into());
        }
    }
    Ok(Pack { top, path, heads })
}

fn delete_refs(made: &[(PathBuf, String)]) {
    for (top, name) in made {
        let _ = run(command(top).args(["update-ref", "-d", name]));
    }
}

/// Fetches a checked pack, noting in `made` the refs that were not there before.
fn fetch(
    pack: &Pack,
    bundle: &str,
    made: &mut Vec<(PathBuf, String)>,
) -> Result<Vec<(u32, CheckpointRepo)>, String> {
    let mut fetch = command(&pack.top);
    // A bundle file is all this call reads: no other transport.
    fetch.env("GIT_ALLOW_PROTOCOL", "file").args([
        "-c",
        "transfer.fsckObjects=true",
        "-c",
        "fetch.fsckObjects=true",
        "fetch",
        "--quiet",
        "--atomic",
        "--no-tags",
        "--no-write-fetch-head",
        "--no-recurse-submodules",
    ]);
    fetch.arg(&pack.path);
    let mut taken = Vec::new();
    let mut new = Vec::new();
    for (number, name, commit) in &pack.heads {
        let reference = format!("{IMPORTED_PREFIX}/{bundle}/{number}");
        fetch.arg(format!("{name}:{reference}"));
        if run(command(&pack.top).args(["rev-parse", "--verify", "--quiet", &reference])).is_err() {
            new.push((pack.top.clone(), reference.clone()));
        }
        taken.push((
            *number,
            CheckpointRepo {
                root: pack.top.to_string_lossy().into_owned(),
                commit: commit.clone(),
                reference,
            },
        ));
    }
    run(&mut fetch)?;
    made.append(&mut new);
    Ok(taken)
}

/// Takes the checkpoints of the imported session into the fork, and returns what to tell the
/// user. `Err` means nothing was left in any repository.
pub(crate) fn take(take: &Take<'_>) -> Result<Vec<String>, String> {
    // Every pick is judged, whether or not the bundle holds anything for it.
    let mut picked = BTreeMap::new();
    for (index, pick) in take.picks.iter().enumerate() {
        if let Some(pick) = pick {
            picked.insert(index, fork_repository(pick, take.repositories)?);
        }
    }
    let tops: BTreeSet<&PathBuf> = picked.values().collect();
    if tops.len() != picked.len() {
        return Err("the same repository is picked twice".into());
    }
    let listing = std::fs::read(packs_dir(take.data_dir, take.source).join(LISTING))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Listing>(&bytes).ok())
        .unwrap_or_default();
    let mut numbers: BTreeMap<usize, BTreeSet<u32>> = BTreeMap::new();
    for included in &listing.included {
        numbers
            .entry(included.repository)
            .or_default()
            .insert(included.number);
    }
    if numbers.is_empty() {
        return Ok(vec![NO_PACK.to_string()]);
    }
    // Both become part of a ref name.
    let plain = |id: &str| {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    if !plain(take.source_id) || !plain(take.bundle) {
        return Err("the bundle's session id cannot be part of a ref".into());
    }
    let mut notices = Vec::new();
    let mut packs = Vec::new();
    for (index, numbers) in &numbers {
        match picked.remove(index) {
            Some(top) => packs.push(check(take, *index, numbers, top)?),
            None => notices.push(format!(
                "The checkpoints of the bundle's repository {} were not taken: no folder was \
                 picked for it, so rewinding to them is unavailable.",
                index + 1
            )),
        }
    }
    let mut made = Vec::new();
    let written = write(take, &packs, &mut made);
    if written.is_err() {
        delete_refs(&made);
    }
    written?;
    Ok(notices)
}

fn write(take: &Take<'_>, packs: &[Pack], made: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
    let mut records: BTreeMap<u32, Vec<CheckpointRepo>> = BTreeMap::new();
    for pack in packs {
        for (number, repo) in fetch(pack, take.bundle, made)? {
            records.entry(number).or_default().push(repo);
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    for (number, repos) in records {
        checkpoints::record_imported(
            take.data_dir,
            take.fork,
            number,
            now,
            repos,
            take.journal_offset,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::HashCache;

    const SOURCE_ID: &str = "made-here";
    const BUNDLE: &str = "ab12";

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "core.autocrlf=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A repository with one commit, the data folder of a daemon, and an imported session
    /// whose pack holds checkpoint 1: the file as `packed` on top of that commit.
    struct World {
        _root: tempfile::TempDir,
        data: PathBuf,
        repo: PathBuf,
        picks: Vec<Option<String>>,
    }

    impl World {
        fn new(reference: &str, clone_before_base: bool) -> World {
            let root = tempfile::tempdir().expect("a folder");
            let data = root.path().join("data");
            let source = root.path().join("source");
            let repo = root.path().join("repo");
            std::fs::create_dir_all(&source).expect("source");
            git(&source, &["init", "--quiet"]);
            std::fs::write(source.join("a.txt"), "first\n").expect("file");
            git(&source, &["add", "a.txt"]);
            git(&source, &["commit", "--quiet", "-m", "first"]);
            if clone_before_base {
                git(root.path(), &["clone", "--quiet", "source", "repo"]);
            }
            std::fs::write(source.join("a.txt"), "base\n").expect("file");
            git(&source, &["commit", "--quiet", "-am", "base"]);
            if !clone_before_base {
                git(root.path(), &["clone", "--quiet", "source", "repo"]);
            }
            let base = git(&source, &["rev-parse", "HEAD"]);
            std::fs::write(source.join("a.txt"), "packed\n").expect("file");
            git(&source, &["add", "a.txt"]);
            let tree = git(&source, &["write-tree"]);
            let commit = git(&source, &["commit-tree", &tree, "-p", &base, "-m", "cp"]);
            git(&source, &["update-ref", reference, &commit]);
            let packs = packs_dir(&data, "imported");
            std::fs::create_dir_all(&packs).expect("packs");
            let pack = packs.join("checkpoints.pack");
            let exclude = format!("^{base}");
            let pack_arg = pack.to_string_lossy().into_owned();
            git(
                &source,
                &[
                    "bundle", "create", "--quiet", &pack_arg, reference, &exclude,
                ],
            );
            std::fs::write(
                packs.join(LISTING),
                r#"{"included":[{"number":1,"repository":0}]}"#,
            )
            .expect("listing");
            let picks = vec![Some(repo.to_string_lossy().into_owned())];
            World {
                data,
                repo,
                picks,
                _root: root,
            }
        }

        fn good() -> World {
            World::new("refs/imperium/checkpoints/made-here/1", false)
        }

        fn take_in(&self, repositories: &[PathBuf]) -> Result<Vec<String>, String> {
            take(&Take {
                data_dir: &self.data,
                source: "imported",
                bundle: BUNDLE,
                source_id: SOURCE_ID,
                fork: "fork",
                journal_offset: 0,
                picks: &self.picks,
                repositories,
            })
        }

        fn take(&self) -> Result<Vec<String>, String> {
            self.take_in(std::slice::from_ref(&self.repo))
        }

        /// Every ref, HEAD, the index and the file.
        fn state(&self) -> (String, String, String, String) {
            (
                git(&self.repo, &["for-each-ref"]),
                git(&self.repo, &["symbolic-ref", "HEAD"]),
                git(&self.repo, &["ls-files", "--stage"]),
                std::fs::read_to_string(self.repo.join("a.txt")).expect("file"),
            )
        }
    }

    const IMPORTED: &str = "refs/imperium/imported/ab12/1";

    #[test]
    fn an_import_adds_only_imported_refs_and_rewinds_to_them() {
        let world = World::good();
        let before = world.state();
        assert_eq!(world.take(), Ok(Vec::new()));
        let after = world.state();
        let new: Vec<_> = after
            .0
            .lines()
            .filter(|line| !before.0.lines().any(|old| old == *line))
            .collect();
        assert!(new.len() == 1 && new[0].ends_with(IMPORTED), "{new:?}");
        assert_eq!(
            (&after.1, &after.2, &after.3),
            (&before.1, &before.2, &before.3)
        );

        let records = checkpoints::recorded(&world.data, "fork");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind, "rewind");
        assert!(!records[0].conversation);
        let repo = &records[0].repos[0];
        let files = checkpoints::commit_files(&world.repo, &repo.commit).expect("files");
        checkpoints::restore(&world.repo, &files, &mut HashCache::default()).expect("restored");
        assert_eq!(world.state().3, "packed\n");
    }

    #[test]
    fn deleting_the_fork_deletes_its_imported_refs() {
        let world = World::good();
        world.take().expect("taken");
        checkpoints::forget(&world.data, "fork");
        assert!(!world.state().0.contains(IMPORTED));
    }

    #[test]
    fn a_ref_outside_the_sessions_prefix_is_refused() {
        for reference in [
            "refs/heads/sneaky",
            "refs/imperium/checkpoints/another/1",
            "refs/imperium/checkpoints/made-here/1-1",
        ] {
            let world = World::new(reference, false);
            let before = world.state();
            let refused = world.take().expect_err("refused");
            assert!(refused.contains("not the session's"), "{refused}");
            assert_eq!(world.state(), before);
        }
    }

    #[test]
    fn a_missing_prerequisite_is_named() {
        let world = World::new("refs/imperium/checkpoints/made-here/1", true);
        let before = world.state();
        let refused = world.take().expect_err("refused");
        assert!(refused.contains("lacks commit "), "{refused}");
        assert_eq!(world.state(), before);
    }

    #[test]
    fn a_corrupt_pack_writes_no_ref() {
        let world = World::good();
        let pack = packs_dir(&world.data, "imported").join("checkpoints.pack");
        let mut bytes = std::fs::read(&pack).expect("pack");
        let at = bytes.len() - 30;
        bytes[at] ^= 0xff;
        std::fs::write(&pack, bytes).expect("pack");
        let before = world.state();
        world.take().expect_err("refused");
        assert_eq!(world.state(), before);
    }

    #[test]
    fn a_repository_that_is_not_the_forks_is_refused() {
        let world = World::good();
        let before = world.state();
        let other = world.data.join("..").join("source");
        let refused = world.take_in(&[other]).expect_err("refused");
        assert!(refused.contains("this fork works in"), "{refused}");
        assert_eq!(world.state(), before);
    }

    #[test]
    fn a_bundle_without_a_pack_says_rewinding_is_unavailable() {
        let mut world = World::good();
        std::fs::remove_dir_all(packs_dir(&world.data, "imported")).expect("no packs");
        world.picks.clear();
        assert_eq!(world.take(), Ok(vec![NO_PACK.to_string()]));
    }

    #[test]
    fn only_pack_entries_are_kept_beside_the_session() {
        assert!(is_pack_entry("checkpoints.json"));
        assert!(is_pack_entry("checkpoints-12.pack"));
        for name in [
            "journal.jsonl",
            "checkpoints-.pack",
            "checkpoints-x.pack",
            "a.pack",
        ] {
            assert!(!is_pack_entry(name), "{name}");
        }
    }
}
