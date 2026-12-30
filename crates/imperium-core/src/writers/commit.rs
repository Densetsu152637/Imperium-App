//! Commit a writer’s work on its own branch.
use super::*;

/// Runs `command` for at most `seconds`; it is killed when it takes longer.
fn run_for(command: &mut Command, seconds: u64) -> Result<(), String> {
    safe_git::run_until(command, None, Instant::now() + Duration::from_secs(seconds))
        .map(|_| ())
        .map_err(|error| {
            if error.contains("did not finish") {
                format!("git did not finish within {seconds} seconds")
            } else {
                error
            }
        })
}

/// Commits everything changed in the worktree at `root` on its branch `branch` (nothing when
/// there is nothing to commit), except files the safety floor covers (secrets), which stay
/// uncommitted. Returns the commit the branch is at and the files held back.
pub(super) fn commit_all(
    root: &Path,
    task: &str,
    branch: &str,
    journal: &Path,
    mode: imperium_config::CommitCoauthors,
) -> Result<(String, Vec<String>), String> {
    // The writer may have switched branches (or detached HEAD); committing then would put its
    // work on a branch that is not its own.
    let wanted = format!("refs/heads/{branch}");
    let on = git(root, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
    if on != wanted {
        let shown = if on.is_empty() {
            "a detached HEAD".to_string()
        } else {
            on
        };
        return Err(format!(
            "the worktree is on {shown} instead of its branch {branch}"
        ));
    }
    check_repository_config(root, Step::Commit, "commit it")?;
    git(root, &["add", "-A"])?;
    // Files that hold secrets are not committed for the writer. The names are read separated by
    // NULs, so a name with unusual characters (which git would otherwise quote) is checked as it
    // is written.
    let staged_names = git(
        root,
        &["diff", "--cached", "-z", "--name-only", "--no-ext-diff"],
    )?;
    let held: Vec<String> = staged_names
        .split('\0')
        .filter(|name| !name.is_empty())
        .filter(|name| {
            safety_floor(
                CallKind::Edit,
                &Target::Path {
                    absolute: format!("/{name}"),
                    relative: None,
                },
            )
        })
        .map(str::to_string)
        .collect();
    if !held.is_empty() {
        let mut reset = safe_git::command(root);
        reset.args(["reset", "-q", "HEAD", "--"]).args(&held);
        safe_git::run(&mut reset)?;
    }
    let staged = safe_git::output(safe_git::command(root).args([
        "diff",
        "--cached",
        "--quiet",
        "--no-ext-diff",
        "--no-textconv",
    ]))
    .map_err(|error| error.to_string())?;
    if staged.status.code() == Some(1) {
        let credits = crate::coauthors::staged(root, journal, mode, &[]);
        let message = credits.message(&format!("Writer subagent {task}"));
        let mut commit = safe_git::command(root);
        // Never signed (a signing program may wait for a person); a machine without a git
        // identity still commits, as Imperium.
        commit.args(["-c", "commit.gpgsign=false"]);
        let identified = git(root, &["config", "user.email"]).is_ok_and(|email| !email.is_empty());
        if !identified {
            commit.args([
                "-c",
                "user.name=Imperium",
                "-c",
                "user.email=imperium@localhost",
            ]);
        }
        commit.args(["commit", "--no-verify", "--quiet", "-m", &message]);
        run_for(&mut commit, COMMIT_SECONDS)?;
        credits.committed();
    } else if !staged.status.success() {
        return Err(String::from_utf8_lossy(&staged.stderr).trim().to_string());
    }
    Ok((git(root, &["rev-parse", "HEAD"])?, held))
}

/// The report for one worktree: its commit, files, and merge outlook.
pub(super) fn report_tree(
    entry: &Entry,
    tree: &Tree,
    others: &[Entry],
    commit: bool,
    writers: &GitWriterTrees,
) -> String {
    let root = Path::new(&tree.root);
    if !commit {
        return format!(
            "Branch {} ({}): not committed, because a permission rule (git_commit) or plan mode \
             forbids committing. The writer's changes stay uncommitted in that worktree, which \
             stays; commit them there or let the user review them.",
            entry.branch, tree.root
        );
    }
    let mode = writers
        .daemon
        .upgrade()
        .map_or(imperium_config::CommitCoauthors::Off, |daemon| {
            daemon.settings().harness.commit_coauthors
        });
    let (head, held) = match commit_all(root, &entry.task, &entry.branch, &writers.journal, mode) {
        Ok(done) => done,
        Err(error) => {
            return format!(
                "Branch {} in {} could not be committed ({error}); its changes are in the \
                 worktree, which stays.",
                entry.branch, tree.root
            );
        }
    };
    describe_commit(entry, tree, others, head, held)
}
