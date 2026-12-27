//! The history of memory (MG/5): a bare git repository per scope under `<data>/memory/history`,
//! written with plumbing only, so no work tree, attributes, hooks or line-ending rewriting are
//! involved and a `Memory.md` inside a user's repository leaves no trace there. A history that
//! fails never fails the write; it is warned about once.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use imperium_memory::Scope;
use imperium_memory::change::{Change, ChangeSink};
use imperium_protocol::methods::MemoryChange;

use crate::safe_git;

/// One history writer at a time.
static TURN: Mutex<()> = Mutex::new(());
static FAILED: AtomicBool = AtomicBool::new(false);

pub(crate) const EXTERNAL: &str = "external edit";
const WARNING: &str = "a change of memory could not be recorded in its history (is git installed?)";

#[derive(Debug)]
pub(crate) struct History {
    root: PathBuf,
}

/// The sink the daemon installs on a session's memory.
pub(crate) fn sink(data_dir: &Path) -> Arc<dyn ChangeSink> {
    Arc::new(History::new(data_dir))
}

/// The warning to show when a change was not recorded.
pub(crate) fn warning() -> Option<String> {
    FAILED.load(Ordering::Relaxed).then(|| WARNING.to_string())
}

impl ChangeSink for History {
    fn record(&self, change: &Change) {
        let environment = change.environment.as_deref();
        let file = match change.scope {
            Scope::Global => format!("{}.md", change.entry),
            Scope::Environment => change.entry.clone(),
        };
        let done = self.repo(environment).and_then(|repo| {
            let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
            // What was there before and is not in the history yet was written by someone else.
            repo.commit(&file, change.before.as_deref(), EXTERNAL, "", None, None)?;
            let entries = touched(change);
            repo.commit(
                &file,
                change.after.as_deref(),
                &change.tool,
                &entries,
                change.session.as_deref(),
                change.agent.as_deref(),
            )
        });
        if let Err(error) = done
            && !FAILED.swap(true, Ordering::Relaxed)
        {
            tracing::warn!("{WARNING}: {error}");
        }
    }
}

/// The entries a change touched: the entry, or the sections of a `Memory.md` that differ.
fn touched(change: &Change) -> String {
    if change.scope == Scope::Global {
        return format!("Entry: {}", change.entry);
    }
    let read = |text: &Option<String>| {
        imperium_memory::environment::sections(text.as_deref().unwrap_or_default())
    };
    let (before, after) = (read(&change.before), read(&change.after));
    let mut names: Vec<&str> = before
        .iter()
        .filter(|s| !after.contains(s))
        .chain(after.iter().filter(|s| !before.contains(s)))
        .map(|s| s.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    let lines: Vec<String> = names.iter().map(|n| format!("Entry: {n}")).collect();
    lines.join("\n")
}

/// One scope's repository.
pub(crate) struct Repo(PathBuf);

impl History {
    pub(crate) fn new(data_dir: &Path) -> Self {
        History {
            root: data_dir.join("memory").join("history"),
        }
    }

    /// The repository of the global scope or of an environment, made when missing.
    pub(crate) fn repo(&self, environment: Option<&str>) -> Result<Repo, String> {
        let name = match environment {
            None => "global".to_string(),
            Some(id)
                if !id.is_empty()
                    && id
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) =>
            {
                format!("env-{id}")
            }
            Some(_) => return Err("not an environment id".to_string()),
        };
        let path = self.root.join(name);
        if !path.join("HEAD").is_file() {
            std::fs::create_dir_all(&path).map_err(|error| error.to_string())?;
            safe_git::run(safe_git::command(&path).args(["init", "--quiet", "--bare"]))?;
        }
        Ok(Repo(path))
    }
}

impl Repo {
    fn git(&self, args: &[&str]) -> Result<String, String> {
        safe_git::run(&mut self.command(args))
            .map(|out| String::from_utf8_lossy(&out).into_owned())
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = safe_git::command(&self.0);
        command
            .arg(format!("--git-dir={}", self.0.display()))
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_AUTHOR_NAME", "Imperium")
            .env("GIT_AUTHOR_EMAIL", "imperium@localhost")
            .env("GIT_COMMITTER_NAME", "Imperium")
            .env("GIT_COMMITTER_EMAIL", "imperium@localhost");
        command
    }

    fn head(&self) -> Option<String> {
        self.git(&["rev-parse", "--verify", "--quiet", "HEAD"])
            .ok()
            .map(|head| head.trim().to_string())
    }

    /// The file's text at `rev`; `None` when it was not there.
    pub(crate) fn at(&self, rev: &str, file: &str) -> Option<String> {
        self.git(&["cat-file", "blob", &format!("{rev}:{file}")])
            .ok()
    }

    /// Takes `file` out of the index. `update-index --force-remove` needs a work tree, which
    /// this bare repository has not: an index entry of mode 0 removes it.
    fn remove(&self, file: &str) -> Result<(), String> {
        let line = format!("0 {}\t{file}\n", "0".repeat(40));
        safe_git::run_with_input(
            &mut self.command(&["update-index", "--index-info"]),
            line.into_bytes(),
        )?;
        Ok(())
    }

    /// Commits `text` as `file` (`None`: it is gone), unless the history has it already.
    pub(crate) fn commit(
        &self,
        file: &str,
        text: Option<&str>,
        tool: &str,
        entries: &str,
        session: Option<&str>,
        agent: Option<&str>,
    ) -> Result<(), String> {
        let head = self.head();
        if head.as_deref().and_then(|h| self.at(h, file)).as_deref() == text {
            return Ok(());
        }
        match text {
            Some(text) => {
                let pending = self.0.join("pending");
                std::fs::write(&pending, text).map_err(|error| error.to_string())?;
                let path = pending.display().to_string();
                let oid = self.git(&["hash-object", "-w", "--no-filters", &path]);
                let _ = std::fs::remove_file(&pending);
                let entry = format!("100644,{},{file}", oid?.trim());
                self.git(&["update-index", "--add", "--cacheinfo", &entry])?;
            }
            None => self.remove(file)?,
        }
        let tree = self.git(&["write-tree"])?;
        let mut message = format!("{tool}: {file}\n\n{entries}");
        if let Some(session) = session {
            message.push_str(&format!("\nSession: {session}"));
        }
        if let Some(agent) = agent {
            message.push_str(&format!("\nAgent: {agent}"));
        }
        let mut args = vec!["commit-tree", tree.trim(), "-m", &message];
        if let Some(head) = &head {
            args.extend(["-p", head]);
        }
        let commit = self.git(&args)?;
        self.git(&["update-ref", "HEAD", commit.trim()])?;
        Ok(())
    }

    /// The changes of `file`, newest first; with a `section`, only those that touched it and the
    /// external edits.
    pub(crate) fn log(
        &self,
        file: &str,
        section: Option<&str>,
    ) -> Result<Vec<MemoryChange>, String> {
        if self.head().is_none() {
            return Ok(Vec::new());
        }
        let out = self.git(&[
            "log",
            "--format=%H%x1f%ct%x1f%s%x1f%B%x1e",
            "HEAD",
            "--",
            file,
        ])?;
        Ok(out
            .split('\u{1e}')
            .filter_map(|record| {
                let mut fields = record.trim_start().splitn(4, '\u{1f}');
                let rev = fields.next().filter(|rev| !rev.is_empty())?;
                let at: u64 = fields.next()?.parse().ok()?;
                let tool = fields.next()?.split(':').next()?.to_string();
                let body = fields.next()?;
                let trailer = move |key: &'static str| {
                    body.lines().filter_map(move |line| line.strip_prefix(key))
                };
                if let Some(section) = section
                    && tool != EXTERNAL
                    && !trailer("Entry: ").any(|name| name == section)
                {
                    return None;
                }
                Some(MemoryChange {
                    rev: rev.to_string(),
                    at_ms: at * 1000,
                    tool,
                    session_id: trailer("Session: ").next().map(str::to_string),
                    agent_id: trailer("Agent: ").next().map(str::to_string),
                })
            })
            .collect())
    }

    /// Rewrites the history without `file`, and drops the objects nothing points at any more.
    pub(crate) fn purge(&self, file: &str) -> Result<(), String> {
        let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
        if self.head().is_none() {
            return Ok(());
        }
        let commits = self.git(&["rev-list", "--reverse", "HEAD"])?;
        let mut parent: Option<(String, String)> = None;
        for old in commits.lines() {
            self.git(&["read-tree", old])?;
            self.remove(file)?;
            let tree = self.git(&["write-tree"])?.trim().to_string();
            // A commit that changed only the purged file has nothing left to say.
            let before = match &parent {
                Some((_, tree)) => tree.clone(),
                None => self
                    .git(&["hash-object", "-t", "tree", "--stdin"])?
                    .trim()
                    .to_string(),
            };
            if tree == before {
                continue;
            }
            let message = self.git(&["log", "-1", "--format=%B", old])?;
            let mut args = vec!["commit-tree", tree.as_str(), "-m", message.trim()];
            if let Some((commit, _)) = &parent {
                args.extend(["-p", commit]);
            }
            let commit = self.git(&args)?.trim().to_string();
            parent = Some((commit, tree));
        }
        match &parent {
            Some((commit, _)) => {
                self.git(&["update-ref", "HEAD", commit])?;
                self.git(&["read-tree", "HEAD"])?;
            }
            None => {
                let branch = self.git(&["symbolic-ref", "HEAD"])?;
                self.git(&["update-ref", "-d", branch.trim()])?;
                self.git(&["read-tree", "--empty"])?;
            }
        }
        self.git(&["reflog", "expire", "--all", "--expire=now"])?;
        self.git(&["prune", "--expire=now"])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_memory::change::By;
    use imperium_memory::{NewEntry, Store};

    fn entry(body: &str) -> NewEntry {
        NewEntry {
            name: "shell".into(),
            description: "the shell".into(),
            kind: "user".into(),
            scope: Scope::Global,
            source: "test".into(),
            body: body.into(),
        }
    }

    #[test]
    fn writes_and_forgets_are_recorded_restored_and_purged() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path()).with_sink(sink(data.path()));
        // Written before anyone kept history.
        Store::new(data.path()).save(entry("bash")).unwrap();
        let by = By {
            tool: "memory_remember".into(),
            session: Some("s1".into()),
            agent: Some("root".into()),
        };
        store.by(by).save(entry("fish\n")).unwrap();
        assert!(store.forget("shell", Scope::Global).unwrap());

        let repo = History::new(data.path()).repo(None).unwrap();
        let log = repo.log("shell.md", None).unwrap();
        let tools: Vec<&str> = log.iter().map(|c| c.tool.as_str()).collect();
        assert_eq!(tools, ["user", "memory_remember", EXTERNAL]);
        assert_eq!(log[1].session_id.as_deref(), Some("s1"));
        assert!(repo.at(&log[2].rev, "shell.md").unwrap().contains("bash"));

        repo.purge("shell.md").unwrap();
        assert!(repo.log("shell.md", None).unwrap().is_empty());
        assert!(repo.at(&log[2].rev, "shell.md").is_none());
    }

    #[test]
    fn a_history_that_cannot_be_written_leaves_the_write_done_and_warns() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("memory")).unwrap();
        // A file where the history folder would be.
        std::fs::write(data.path().join("memory").join("history"), "x").unwrap();
        let store = Store::new(data.path()).with_sink(sink(data.path()));
        store.save(entry("bash")).unwrap();
        assert!(store.get("shell").is_some());
        assert!(warning().is_some());
    }

    #[test]
    fn a_memory_file_in_a_users_repository_adds_nothing_to_it() {
        let data = tempfile::tempdir().unwrap();
        let theirs = tempfile::tempdir().unwrap();
        let memory =
            imperium_memory::environment::EnvironmentMemory::new(theirs.path().join("Memory.md"))
                .with_sink("env".into(), sink(data.path()));
        memory
            .set_section("Build", Some("## Build\n\nmake\n"))
            .unwrap();
        let names: Vec<String> = std::fs::read_dir(theirs.path())
            .unwrap()
            .flatten()
            .map(|file| file.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.ends_with(".lock"))
            .collect();
        assert_eq!(names, ["Memory.md"]);
    }
}
