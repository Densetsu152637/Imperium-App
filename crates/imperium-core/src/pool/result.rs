//! Turn-boundary capture of a writer task: what the walk ([`super::walk`]) reports becomes a
//! commit in the task's own git folder, under `refs/pool/<task>/`, and at the end a bundle. It
//! takes no path of the work folder, and all its git calls are in pool mode, so no program that a
//! configuration or attribute file names can run. Files the wire commit's `.gitignore` files
//! ignore stay out; files the wire commit tracks always stay in.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::grants::Grants;
use super::session::Commands;
use super::walk::{self, Kind};
use crate::safe_git::{pool_command, run, run_with_input};

/// Why a walk stored nothing further: the granted values it redacts with are gone.
pub(super) const LAPSED: &str = "the lease ran out";

/// Most files a capture takes.
const MAX_FILES: usize = 100_000;
/// Most bytes of paths handed to one read, within every system's command line.
const BATCH: usize = 16 * 1024;
/// Most bytes of the returned bundle.
const MAX_BUNDLE: u64 = 16 << 20;
const LINK: &str = "120000";

/// Path to mode and blob id.
type Tree = BTreeMap<String, (String, String)>;

pub(super) struct Writer {
    git_dir: PathBuf,
    /// Holds the index, the ignore files of the wire commit and the bundle; not mounted anywhere.
    scratch: PathBuf,
    name: String,
    wire: String,
    /// What the wire commit holds.
    known: Tree,
    tip: String,
    tree: Tree,
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn io(error: std::io::Error) -> String {
    format!("the folder cannot be captured: {}", error.kind())
}

impl Writer {
    /// Reads the wire commit of the task's git folder. Blocks.
    pub(super) fn open(
        git_dir: &Path,
        scratch: &Path,
        task: &str,
        wire: &str,
    ) -> Result<Writer, String> {
        let ignore = scratch.join("ignore");
        std::fs::create_dir_all(&ignore).map_err(io)?;
        std::fs::write(scratch.join("empty"), "").map_err(io)?;
        let mut writer = Writer {
            git_dir: git_dir.to_path_buf(),
            scratch: scratch.to_path_buf(),
            name: format!("refs/pool/{task}/head"),
            wire: wire.to_string(),
            known: Tree::new(),
            tip: wire.to_string(),
            tree: Tree::new(),
        };
        let listed = writer.git(&["ls-tree", "-r", "-z", "--full-tree", wire])?;
        for record in listed.split(|&b| b == 0).filter(|r| !r.is_empty()) {
            let record = String::from_utf8(record.to_vec()).map_err(|_| "a path is not text")?;
            let (head, path) = record
                .split_once('\t')
                .ok_or("the wire commit cannot be read")?;
            let mut head = head.split(' ');
            let (Some(mode), Some(_), Some(id)) = (head.next(), head.next(), head.next()) else {
                return Err("the wire commit cannot be read".into());
            };
            if path.ends_with(".gitignore")
                && mode != LINK
                && crate::checkpoints::safe_relative(path)
                && path.split('/').all(|part| part != "..")
            {
                let body = writer.git(&["cat-file", "blob", id])?;
                let file = ignore.join(path);
                std::fs::create_dir_all(file.parent().unwrap_or(&ignore)).map_err(io)?;
                std::fs::write(file, body).map_err(io)?;
            }
            writer
                .known
                .insert(path.to_string(), (mode.to_string(), id.to_string()));
        }
        writer.tree = writer.known.clone();
        Ok(writer)
    }

    fn command(&self, work_tree: Option<&Path>) -> std::process::Command {
        pool_command(&self.git_dir, work_tree, &self.scratch.join("empty"))
    }

    fn git(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        run(self.command(None).args(args))
    }

    /// The paths of `paths` that the wire commit's ignore files ignore.
    fn ignored(&self, paths: Vec<&str>) -> Result<HashSet<String>, String> {
        if paths.is_empty() {
            return Ok(HashSet::new());
        }
        let mut excludes = std::ffi::OsString::from("core.excludesFile=");
        excludes.push(crate::safe_git::plain(&self.scratch.join("empty")));
        let mut command = self.command(Some(&self.scratch.join("ignore")));
        command
            // Git reads each folder's ignore file from where it stands.
            .arg("-C")
            .arg(crate::safe_git::plain(&self.scratch.join("ignore")))
            .arg("-c")
            .arg(excludes)
            .args(["check-ignore", "--no-index", "--stdin", "-z"])
            // `check-ignore` refuses to start with it.
            .env_remove("GIT_LITERAL_PATHSPECS")
            .stdin(Stdio::piped());
        let mut child = command.spawn().map_err(io)?;
        let input: Vec<u8> = paths
            .iter()
            .flat_map(|path| path.bytes().chain([0]))
            .collect();
        let mut pipe = child.stdin.take().ok_or("git takes no input")?;
        let feed = std::thread::spawn(move || pipe.write_all(&input));
        let done = child.wait_with_output().map_err(io)?;
        let fed = feed.join();
        // 1: nothing is ignored.
        if !matches!(done.status.code(), Some(0 | 1)) || !matches!(fed, Ok(Ok(()))) {
            return Err("the ignore rules cannot be applied".into());
        }
        Ok(done
            .stdout
            .split(|&b| b == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    }

    fn blob(&self, body: Vec<u8>) -> Result<String, String> {
        let mut command = self.command(None);
        command.args(["hash-object", "-w", "--no-filters", "--stdin"]);
        Ok(text(run_with_input(&mut command, body)?))
    }

    /// Walks the folder and commits what changed. The ref does not move on any failure.
    /// Returns the new commit, if there is one.
    pub(super) async fn capture(
        &mut self,
        commands: &dyn Commands,
        grants: &Grants,
    ) -> Result<Option<String>, String> {
        let listed = walk::parse_list(&commands.walk(walk::LIST, &[]).await?)?;
        if listed.len() > MAX_FILES {
            return Err("the folder holds too many files".into());
        }
        let untracked = listed
            .iter()
            .map(|(path, _)| path.as_str())
            .filter(|path| !self.known.contains_key(*path))
            .collect();
        let ignored = self.ignored(untracked)?;
        let mut tree = Tree::new();
        let mut files = Vec::new();
        for (path, kind) in listed {
            if ignored.contains(&path) {
                continue;
            }
            let shown = grants
                .redact_bytes(path.clone().into_bytes())
                .ok_or(LAPSED)?;
            if shown != path.as_bytes() {
                return Err("a file name holds a granted secret".into());
            }
            let known = self.known.get(&path).map(|(mode, _)| mode.as_str());
            match kind {
                Kind::Link(target) => {
                    let id = self.blob(grants.redact_bytes(target).ok_or(LAPSED)?)?;
                    tree.insert(path, (LINK.to_string(), id));
                }
                Kind::File(executable) => {
                    let mode = match known {
                        // Links are checked out as plain files that hold the target.
                        Some(LINK) => LINK,
                        // Windows mounts do not keep the execute bit.
                        Some(mode) if cfg!(windows) => mode,
                        _ if executable && !cfg!(windows) => "100755",
                        _ => "100644",
                    };
                    let prior = self.tree.get(&path).map_or("-", |(_, id)| id.as_str());
                    tree.insert(path.clone(), (mode.to_string(), prior.to_string()));
                    files.push((format!("./{path}"), prior.to_string()));
                }
            }
        }
        for (path, body) in read_changed(commands, &files).await? {
            let id = self.blob(grants.redact_bytes(body).ok_or(LAPSED)?)?;
            tree.get_mut(&path)
                .ok_or("the walk gave a file that was not asked")?
                .1 = id;
        }
        if tree.values().any(|(_, id)| id == "-") {
            return Err("a file was not read".into());
        }
        self.commit(tree)
    }

    fn commit(&mut self, tree: Tree) -> Result<Option<String>, String> {
        if tree == self.tree {
            return Ok(None);
        }
        let index = self.scratch.join("index");
        let _ = std::fs::remove_file(&index);
        let lines: Vec<u8> = tree
            .iter()
            .flat_map(|(path, (mode, id))| format!("{mode} {id}\t{path}\0").into_bytes())
            .collect();
        let mut command = self.command(None);
        command
            .env("GIT_INDEX_FILE", crate::safe_git::plain(&index))
            .args(["update-index", "-z", "--index-info"]);
        run_with_input(&mut command, lines)?;
        let mut command = self.command(None);
        command
            .env("GIT_INDEX_FILE", crate::safe_git::plain(&index))
            .arg("write-tree");
        let id = text(run(&mut command)?);
        let mut command = self.command(None);
        for who in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{who}_NAME"), "imperium-pool")
                .env(format!("GIT_{who}_EMAIL"), "pool@imperium.invalid");
        }
        command.args([
            "commit-tree",
            "--no-gpg-sign",
            &id,
            "-p",
            &self.tip,
            "-m",
            "pool: turn",
        ]);
        let commit = text(run(&mut command)?);
        self.git(&["update-ref", "--no-deref", &self.name, &commit])?;
        self.tip.clone_from(&commit);
        self.tree = tree;
        Ok(Some(commit))
    }

    /// The bundle of the commits after the wire commit, if there are any. Blocks.
    pub(super) fn bundle(&self) -> Result<Option<(String, Vec<u8>)>, String> {
        if self.tip == self.wire {
            return Ok(None);
        }
        let file = self.scratch.join("result.bundle");
        let mut command = self.command(None);
        command
            .args(["bundle", "create"])
            .arg(crate::safe_git::plain(&file))
            .arg(&self.name)
            .arg(format!("^{}", self.wire));
        run(&mut command)?;
        if std::fs::metadata(&file).map_err(io)?.len() > MAX_BUNDLE {
            return Err("the result is too large to return".into());
        }
        Ok(Some((self.tip.clone(), std::fs::read(file).map_err(io)?)))
    }
}

/// Reads the files that differ from the blob id given with each, in batches. A batch whose output
/// was cut off is halved.
async fn read_changed(
    commands: &dyn Commands,
    files: &[(String, String)],
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut batches: Vec<&[(String, String)]> = Vec::new();
    let (mut from, mut size) = (0, 0);
    for (at, (path, id)) in files.iter().enumerate() {
        if at > from && size + path.len() + id.len() > BATCH {
            batches.push(&files[from..at]);
            (from, size) = (at, 0);
        }
        size += path.len() + id.len();
    }
    if from < files.len() {
        batches.push(&files[from..]);
    }
    let mut read = Vec::new();
    while let Some(batch) = batches.pop() {
        let args: Vec<String> = batch
            .iter()
            .flat_map(|(path, id)| [path.clone(), id.clone()])
            .collect();
        match walk::parse_read(&commands.walk(walk::READ, &args).await?)? {
            Some(files) => read.extend(files),
            None if batch.len() > 1 => {
                let (left, right) = batch.split_at(batch.len() / 2);
                batches.extend([left, right]);
            }
            None => return Err(format!("{} is too large to capture", batch[0].0)),
        }
    }
    Ok(read)
}

#[cfg(test)]
#[path = "result/tests.rs"]
mod tests;
