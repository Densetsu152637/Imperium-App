//! Git operations for auto-fix worktrees, through the `git` CLI so the user's credentials and
//! configuration apply. Nothing here force-pushes, rewrites published history, or touches the
//! user's own checkout beyond adding a worktree.

use imperium_tools::CapClass;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Git's own variables from the daemon's surroundings that would point a command at another
/// repository, index or program; they are dropped.
const DROPPED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_EXTERNAL_DIFF",
    "GIT_PAGER",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    // `git config` reads only this file when it is set, so the driver listing would miss the
    // repository's own config.
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
];

/// An empty folder made for this process (a fresh private temporary directory), where
/// `core.hooksPath` points: no hook of the repository runs.
fn no_hooks() -> Result<&'static Path, String> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("imperium-no-hooks-")
            .tempdir()
            .ok()
            .map(tempfile::TempDir::keep)
    })
    .as_deref()
    .ok_or_else(|| "could not make an empty hooks folder, so git was not run".to_string())
}

/// Config keys that name a program git runs on a file's contents, for files the attributes
/// (`.gitattributes`, `info/attributes`) send to that driver: filters on checkout, `add`,
/// `status`, `diff`, `stash` and the rest; textconv and external diff commands on porcelain
/// diffs, `log -p`, `show` and `blame`; merge drivers on any merge, `merge-tree` included.
/// Shared with the daemon's own git (`imperium-core`'s `safe_git`), which neutralises the same
/// keys the same way.
pub const DRIVER_KEYS: &str = r"^(filter\..+\.(clean|smudge|process|required)|diff\..+\.(textconv|command)|diff\.external|merge\..+\.driver)$";

/// The arguments of the listing [`driver_overrides`] reads: every value of a [`DRIVER_KEYS`] key
/// with its scope, includes (conditional ones as git evaluates them in the folder it runs in)
/// followed. Run it in the folder the later git call runs in.
pub const DRIVER_LISTING: [&str; 6] = [
    "config",
    "--show-scope",
    "--includes",
    "-z",
    "--get-regexp",
    DRIVER_KEYS,
];

/// From the [`DRIVER_LISTING`] output (`scope NUL key LF value NUL`, in the order git reads
/// them), an override for each key a scope other than the user's own (`system`, `global`) sets:
/// the user's last value for that key, or the neutral one (no command; a filter not required).
/// A filter with no command passes contents through unchanged; a diff or merge driver with no
/// command makes git fail rather than run anything. The user's own drivers (git-lfs) keep
/// working. Only driver keys are ever overridden, so the user's credential helpers, signing and
/// transport settings stay as they are. `None` when the listing cannot be read whole.
pub fn driver_overrides(listing: &[u8]) -> Option<Vec<(String, String)>> {
    let mut fields = listing.split(|byte| *byte == 0);
    let mut user: Vec<(String, String)> = Vec::new();
    let mut repository: Vec<String> = Vec::new();
    while let Some(scope) = fields.next() {
        if scope.is_empty() {
            // The listing's end.
            break;
        }
        let scope = std::str::from_utf8(scope).ok()?;
        let entry = std::str::from_utf8(fields.next()?).ok()?;
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        if key.is_empty() {
            return None;
        }
        if matches!(scope, "system" | "global") {
            user.retain(|(known, _)| known != key);
            user.push((key.to_string(), value.to_string()));
        } else if !repository.iter().any(|known| known == key) {
            repository.push(key.to_string());
        }
    }
    Some(
        repository
            .into_iter()
            .map(|key| {
                let value = match user.iter().find(|(known, _)| *known == key) {
                    Some((_, value)) => value.clone(),
                    None if key.ends_with(".required") => "false".to_string(),
                    None => String::new(),
                };
                (key, value)
            })
            .collect(),
    )
}

/// A git command in `dir` with nothing from the repository able to run a program: its hooks are
/// pointed at an empty folder (a session may have written a hook file, and a repository's own
/// `core.hooksPath` such as `.husky` names files in the worktree), fsmonitor is off, submodules
/// are never entered, git's variables from the surroundings are dropped, and `overrides` (config
/// that wins over every config file) are set.
fn command(dir: &Path, no_hooks: &Path, overrides: &[(String, String)]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    for name in DROPPED_ENV {
        command.env_remove(name);
    }
    let fixed: [(&str, &std::ffi::OsStr); 4] = [
        ("core.hooksPath", no_hooks.as_os_str()),
        ("core.fsmonitor", "false".as_ref()),
        ("submodule.recurse", "false".as_ref()),
        ("push.recurseSubmodules", "no".as_ref()),
    ];
    // `GIT_CONFIG_COUNT` rather than `-c`: a key may hold an `=`, and git passes these on to the
    // git it starts itself (the checkout `worktree add` runs).
    let count = fixed.len() + overrides.len();
    let entries = fixed.into_iter().chain(
        overrides
            .iter()
            .map(|(key, value)| (key.as_str(), std::ffi::OsStr::new(value.as_str()))),
    );
    for (index, (key, value)) in entries.enumerate() {
        command
            .env(format!("GIT_CONFIG_KEY_{index}"), key)
            .env(format!("GIT_CONFIG_VALUE_{index}"), value);
    }
    command
        .env("GIT_CONFIG_COUNT", count.to_string())
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("-C")
        .arg(dir);
    command
}

/// The overrides that neutralise the filter, diff and merge drivers the repository at `dir` sets
/// in its own config, as git sees that config in `dir` ([`driver_overrides`]).
async fn drivers(dir: &Path, no_hooks: &Path) -> Result<Vec<(String, String)>, String> {
    let refused = "the repository's filter, diff and merge drivers could not be listed, so git \
                   was not run";
    let mut listing = command(dir, no_hooks, &[]);
    listing.args(DRIVER_LISTING);
    let output = imperium_tools::internal::output(CapClass::Internal, listing, "git")
        .await
        .map_err(|error| format!("could not run git: {error}"))?;
    match output.status.code() {
        Some(0) => driver_overrides(&output.stdout).ok_or_else(|| refused.to_string()),
        // Nothing matched.
        Some(1) => Ok(Vec::new()),
        _ => Err(refused.to_string()),
    }
}

/// Runs git in `dir` with nothing from the repository able to run a program ([`command`]), the
/// filter, diff and merge drivers its own config names neutralised as git sees that config in
/// `dir` ([`drivers`]). Other config keys that name programs (signing programs, transports,
/// credential answers) are refused by the caller before a commit or push; the user's own
/// credential helper (global config) is left alone, so a push authenticates as usual.
async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = run(dir, args, &[]).await?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// [`git`] without judging the exit status, with more environment variables set.
async fn run(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<std::process::Output, String> {
    let no_hooks = no_hooks()?;
    let overrides = drivers(dir, no_hooks).await?;
    let mut command = command(dir, no_hooks, &overrides);
    command.envs(env.iter().copied()).args(args);
    imperium_tools::internal::output(CapClass::Internal, command, "git")
        .await
        .map_err(|error| format!("could not run git: {error}"))
}

/// Makes `worktree` a worktree of `origin/<branch>` as of now, on a local branch named
/// `local_branch`, with nothing checked out yet: [`check_out`] fills it after the caller has
/// checked the repository's config as git sees it there. The fetched branch must be
/// `expected_head`, the commit GitHub reports for the pull request ([`verify_head`]). An existing
/// auto-fix worktree is left as it is (it is Imperium's own; [`check_out`] resets it).
///
/// Nothing is checked out by `worktree add` itself: the git it starts for the checkout reads the
/// config under the new worktree's own folder and branch (`includeIf "gitdir:"` and
/// `"onbranch:"`), which a listing in `repo` does not see, so its drivers would not be
/// neutralised.
pub async fn prepare_worktree(
    repo: &Path,
    worktree: &Path,
    branch: &str,
    local_branch: &str,
    expected_head: &str,
) -> Result<(), String> {
    git(repo, &["fetch", "origin", branch]).await?;
    verify_head(repo, branch, expected_head).await?;
    if worktree.join(".git").exists() {
        return Ok(());
    }
    if let Some(parent) = worktree.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let remote = format!("origin/{branch}");
    let path = worktree.display().to_string();
    git(
        repo,
        &[
            "worktree",
            "add",
            "--no-checkout",
            "-B",
            local_branch,
            &path,
            &remote,
        ],
    )
    .await?;
    Ok(())
}

/// Checks out `origin/<branch>` in the auto-fix `worktree` ([`prepare_worktree`]), discarding
/// whatever a previous attempt left there, with the drivers neutralised as git sees the config
/// inside that worktree.
pub async fn check_out(worktree: &Path, branch: &str) -> Result<(), String> {
    let remote = format!("origin/{branch}");
    git(worktree, &["reset", "-q", "--hard", &remote]).await?;
    git(worktree, &["clean", "-fd"]).await?;
    Ok(())
}

/// Commits every change in the worktree; false when there was nothing to commit.
pub async fn commit_all(worktree: &Path, message: &str) -> Result<bool, String> {
    stage_all(worktree).await?;
    commit_staged(worktree, message).await
}

/// Commit the index after the caller has inspected it. Returns false for an empty non-merge.
pub async fn commit_staged(worktree: &Path, message: &str) -> Result<bool, String> {
    // A merge that is still open is concluded even when its result equals the branch (every
    // conflict resolved to the branch's own side).
    if !merge_in_progress(worktree).await
        && git(
            worktree,
            &[
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
            ],
        )
        .await
        .is_ok()
    {
        return Ok(false);
    }
    git(worktree, &["commit", "--no-verify", "-m", message]).await?;
    Ok(true)
}

/// Whether a merge is open in the worktree (`MERGE_HEAD` exists): started, not yet committed.
pub async fn merge_in_progress(worktree: &Path) -> bool {
    git(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .await
        .is_ok()
}

/// Stages every change, untracked files included (what [`commit_all`] starts with).
pub async fn stage_all(worktree: &Path) -> Result<(), String> {
    git(worktree, &["add", "-A"]).await.map(|_| ())
}

/// The paths the index still holds as conflicted (`git ls-files -u`): a merge that has not been
/// told, with `git add`, that they are resolved.
pub async fn unmerged_paths(worktree: &Path) -> Result<Vec<String>, String> {
    let output = run(worktree, &["ls-files", "-u", "-z"], &[]).await?;
    if !output.status.success() {
        return Err(format!(
            "git ls-files -u failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let mut paths: Vec<String> = Vec::new();
    for entry in String::from_utf8_lossy(&output.stdout).split('\0') {
        // `<mode> <object> <stage>\t<path>`
        if let Some((_, path)) = entry.split_once('\t')
            && !paths.iter().any(|known| known == path)
        {
            paths.push(path.to_string());
        }
    }
    Ok(paths)
}

/// The line (1-based) of the first conflict marker pair in `text`: a line starting with
/// `<<<<<<< ` (or just those seven characters) followed later by one starting with `>>>>>>> `
/// (or just those). A lone `=======` (a Markdown or reStructuredText underline) is not a marker;
/// the middle line counts only between the two. `.gitattributes` has no say in this.
pub fn first_marker_pair(text: &str) -> Option<usize> {
    let is = |line: &str, mark: &str| {
        line.strip_prefix(mark)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
    };
    let mut open = None;
    for (at, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        match open {
            None if is(line, "<<<<<<<") => open = Some(at + 1),
            Some(start) if is(line, ">>>>>>>") => return Some(start),
            _ => {}
        }
    }
    None
}

/// The largest staged file looked into for conflict markers.
const MARKER_SCAN_BYTES: usize = 8 << 20;
/// The most changed files looked into.
const MARKER_SCAN_FILES: usize = 2000;

/// The staged files (changed from `HEAD`) that hold a conflict marker pair, as `path:line`. The
/// staged blobs are read as they are (`git cat-file`: no filter, no textconv, no attribute), so
/// `conflict-marker-size`, `binary` and `-diff` cannot hide a marker, and a blob with a NUL byte is scanned too; one over
/// [`MARKER_SCAN_BYTES`] is skipped.
pub async fn conflict_markers(worktree: &Path) -> Result<Vec<String>, String> {
    let names = run(
        worktree,
        &[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "-z",
        ],
        &[],
    )
    .await?;
    if !names.status.success() {
        return Err(format!(
            "git diff --cached failed: {}",
            String::from_utf8_lossy(&names.stderr).trim()
        ));
    }
    let names = String::from_utf8_lossy(&names.stdout).into_owned();
    let mut found = Vec::new();
    for path in names
        .split('\0')
        .filter(|path| !path.is_empty())
        .take(MARKER_SCAN_FILES)
    {
        let object = format!(":{path}");
        let blob = run(worktree, &["cat-file", "blob", &object], &[]).await?;
        // A deleted file has no staged blob.
        if !blob.status.success() || blob.stdout.len() > MARKER_SCAN_BYTES {
            continue;
        }
        if let Some(line) = first_marker_pair(&String::from_utf8_lossy(&blob.stdout)) {
            found.push(format!("{path}:{line}"));
        }
    }
    Ok(found)
}

/// How starting the merge of `origin/<base>` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStart {
    /// `HEAD` already has everything the base has: nothing was started.
    UpToDate,
    /// The merge went through without conflicts and waits to be committed.
    Clean,
    /// The merge stopped on conflicts: the files hold markers and the index is unmerged.
    Conflicts,
}

/// Starts merging `origin/<base>` into the worktree's branch without committing, as the daemon's
/// own git (no repository hook runs, git's variables from the surroundings are dropped, and the
/// caller checked the repository's config for programs a merge or its checkout would run).
pub async fn start_merge(worktree: &Path, base: &str) -> Result<MergeStart, String> {
    let target = format!("origin/{base}");
    let output = run(
        worktree,
        &["merge", "--no-commit", "--no-ff", "--no-edit", &target],
        &[("LC_ALL", "C"), ("LANGUAGE", "C")],
    )
    .await?;
    let open = merge_in_progress(worktree).await;
    if output.status.success() {
        return Ok(if open {
            MergeStart::Clean
        } else {
            MergeStart::UpToDate
        });
    }
    if open {
        return Ok(MergeStart::Conflicts);
    }
    Err(format!(
        "git merge failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

/// Gives up an open merge: the worktree goes back to `HEAD`. Nothing happens without one.
pub async fn abort_merge(worktree: &Path) -> Result<(), String> {
    if !merge_in_progress(worktree).await {
        return Ok(());
    }
    git(worktree, &["merge", "--abort"]).await.map(|_| ())
}

/// Whether `origin/<branch>` is `rev` or one of its ancestors: `rev` contains everything the
/// remote branch has.
pub async fn contains_origin(worktree: &Path, branch: &str, rev: &str) -> bool {
    let base = format!("origin/{branch}");
    git(worktree, &["merge-base", "--is-ancestor", &base, rev])
        .await
        .is_ok()
}

/// How many commits a push of `rev` would add to `origin/<branch>` along first parents: a merge
/// of the base branch counts as one, not as every commit it brings in.
pub async fn merge_commits_ahead_of(
    worktree: &Path,
    branch: &str,
    rev: &str,
) -> Result<u64, String> {
    let range = format!("origin/{branch}..{rev}");
    git(
        worktree,
        &["rev-list", "--count", "--first-parent", &range, "--"],
    )
    .await?
    .parse()
    .map_err(|error| format!("unexpected commit count: {error}"))
}

/// Every address a fetch from `origin` comes from, as git resolves them (`git remote get-url
/// --all origin`, the `url.*.insteadOf` rewrites included): where the remote branch really is
/// fetched from, which a push address says nothing about (`pushInsteadOf` can split the two).
pub async fn fetch_urls(dir: &Path) -> Result<Vec<String>, String> {
    let out = git(dir, &["remote", "get-url", "--all", "origin"]).await?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Refuses a fetched `origin/<branch>` that is not `expected`, the commit GitHub reports as the
/// pull request's head: a branch fetched from somewhere else, or one that moved since GitHub was
/// asked, is not what the approval and the push were measured against. Call after a fetch.
pub async fn verify_head(dir: &Path, branch: &str, expected: &str) -> Result<(), String> {
    let remote = format!("origin/{branch}^{{commit}}");
    let actual = git(dir, &["rev-parse", "--verify", "--quiet", &remote])
        .await
        .map_err(|_| "the pull request's branch is not known after the fetch".to_string())?;
    if expected.is_empty() || !actual.eq_ignore_ascii_case(expected) {
        return Err(
            "the pull request's branch on origin is not the commit GitHub reports for it (it moved, or origin is not the repository), so nothing was done"
                .to_string(),
        );
    }
    Ok(())
}

/// Every address a push to `origin` goes to, as git resolves them (`git remote get-url --push
/// --all origin`): `pushurl` (a second one is pushed to as well) and the `url.*.insteadOf` and
/// `pushInsteadOf` rewrites included, so these are where the push really goes.
pub async fn push_urls(dir: &Path) -> Result<Vec<String>, String> {
    let out = git(dir, &["remote", "get-url", "--push", "--all", "origin"]).await?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Pushes the worktree's commit to `branch` on origin. A plain push: if the branch moved
/// meanwhile, the push is rejected rather than overwriting it.
pub async fn push(worktree: &Path, branch: &str) -> Result<(), String> {
    let target = format!("HEAD:refs/heads/{branch}");
    git(
        worktree,
        &[
            "push",
            "--no-verify",
            "--recurse-submodules=no",
            "origin",
            &target,
        ],
    )
    .await
    .map(|_| ())
}

/// Pushes exactly the commit `sha` to `branch` on origin (a plain push, like [`push`]), so what
/// was approved is what goes, whatever `HEAD` is by then.
pub async fn push_commit(worktree: &Path, sha: &str, branch: &str) -> Result<(), String> {
    let target = format!("{sha}:refs/heads/{branch}");
    git(
        worktree,
        &[
            "push",
            "--no-verify",
            "--recurse-submodules=no",
            "origin",
            &target,
        ],
    )
    .await
    .map(|_| ())
}

/// What a push of the worktree's `HEAD` would add to `origin/<branch>`: each changed path with
/// its `git diff --name-status` letter (a rename counts as a delete and an add).
pub async fn changes_since_origin(
    worktree: &Path,
    branch: &str,
) -> Result<Vec<(String, String)>, String> {
    changes_up_to(worktree, branch, "HEAD").await
}

/// What a push of commit `rev` would add to `origin/<branch>`, as [`changes_since_origin`].
pub async fn changes_up_to(
    worktree: &Path,
    branch: &str,
    rev: &str,
) -> Result<Vec<(String, String)>, String> {
    let base = format!("origin/{branch}");
    let out = git(
        worktree,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "--no-renames",
            "-z",
            &base,
            rev,
            "--",
        ],
    )
    .await?;
    let mut fields = out.split('\0').filter(|field| !field.is_empty());
    let mut changes = Vec::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        changes.push((status.to_string(), path.to_string()));
    }
    Ok(changes)
}

/// How many commits a push of the worktree's `HEAD` would add to `origin/<branch>`.
pub async fn commits_ahead(worktree: &Path, branch: &str) -> Result<u64, String> {
    commits_ahead_of(worktree, branch, "HEAD").await
}

/// How many commits a push of commit `rev` would add to `origin/<branch>`.
pub async fn commits_ahead_of(worktree: &Path, branch: &str, rev: &str) -> Result<u64, String> {
    let range = format!("origin/{branch}..{rev}");
    git(worktree, &["rev-list", "--count", &range, "--"])
        .await?
        .parse()
        .map_err(|error| format!("unexpected commit count: {error}"))
}

/// The commit the worktree is at.
pub async fn head(worktree: &Path) -> Result<String, String> {
    git(worktree, &["rev-parse", "HEAD"]).await
}

/// Fetches `origin/<branch>`, so a later comparison is with the remote branch as it is now.
pub async fn fetch(dir: &Path, branch: &str) -> Result<(), String> {
    git(dir, &["fetch", "origin", branch]).await.map(|_| ())
}

/// The branch checked out in `dir` (`HEAD` when it is detached).
pub async fn current_branch(dir: &Path) -> Result<String, String> {
    git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await
}

/// Whether `origin/<branch>` is `HEAD` or one of its ancestors, so a push would add commits to
/// the remote branch and never replace any. False when it is not (behind, diverged) or cannot
/// be told.
pub async fn descends_from_origin(dir: &Path, branch: &str) -> bool {
    let base = format!("origin/{branch}");
    git(dir, &["merge-base", "--is-ancestor", &base, "HEAD"])
        .await
        .is_ok()
}

/// Whether `dir` has no uncommitted change and no untracked file.
pub async fn is_clean(dir: &Path) -> Result<bool, String> {
    git(dir, &["status", "--porcelain"])
        .await
        .map(|out| out.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn repo_with_origin(url: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q"]);
        run(dir.path(), &["remote", "add", "origin", url]);
        dir
    }

    #[test]
    fn a_marker_pair_is_found_and_an_underline_is_not() {
        let text = "intro\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> origin/main\n";
        assert_eq!(first_marker_pair(text), Some(2));
        assert_eq!(first_marker_pair("<<<<<<<\r\na\r\n>>>>>>>\r\n"), Some(1));
        // A title underline, or a marker that is never closed, is text.
        assert_eq!(first_marker_pair("Title\n=======\nbody\n"), None);
        assert_eq!(first_marker_pair("<<<<<<< HEAD\nnever closed\n"), None);
        assert_eq!(first_marker_pair("====== six\n>>>>>>> a\n"), None);
        // Longer runs are not git's markers.
        assert_eq!(first_marker_pair("<<<<<<<< x\n>>>>>>>> y\n"), None);
    }

    fn committed_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q"]);
        run(dir.path(), &["config", "user.name", "Test"]);
        run(dir.path(), &["config", "user.email", "test@example.com"]);
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        run(dir.path(), &["add", "-A"]);
        run(dir.path(), &["commit", "-q", "-m", "a"]);
        dir
    }

    #[tokio::test]
    async fn attributes_cannot_hide_markers_and_a_base_underline_is_not_one() {
        let dir = committed_repo();
        let marked = "x\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> origin/main\n";
        std::fs::write(
            dir.path().join(".gitattributes"),
            "*.txt conflict-marker-size=3\nb.txt binary\nc.txt -diff -merge\n",
        )
        .unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(name), marked).unwrap();
        }
        // What the base added: a Markdown underline (not a marker), and a blob with a NUL byte
        // that holds a marker pair (scanned like any other).
        std::fs::write(dir.path().join("d.md"), "Title\n=======\ntext\n").unwrap();
        std::fs::write(dir.path().join("e.bin"), b"x\0\n<<<<<<< x\n>>>>>>> y\n").unwrap();
        stage_all(dir.path()).await.unwrap();
        let found = conflict_markers(dir.path()).await.unwrap();
        assert_eq!(found, ["a.txt:2", "b.txt:2", "c.txt:2", "e.bin:2"]);
    }

    #[tokio::test]
    async fn a_merge_is_started_by_the_daemon_and_unmerged_paths_are_listed() {
        let dir = committed_repo();
        let sha = |rev: &str| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(["rev-parse", rev])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run(dir.path(), &["branch", "-M", "feature"]);
        run(dir.path(), &["checkout", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "main\n").unwrap();
        run(dir.path(), &["commit", "-q", "-am", "main"]);
        let main = sha("HEAD");
        run(dir.path(), &["checkout", "-q", "feature"]);
        std::fs::write(dir.path().join("a.txt"), "feature\n").unwrap();
        run(dir.path(), &["commit", "-q", "-am", "feature"]);
        run(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", &main],
        );
        assert_eq!(
            start_merge(dir.path(), "main").await.unwrap(),
            MergeStart::Conflicts
        );
        assert!(merge_in_progress(dir.path()).await);
        assert_eq!(unmerged_paths(dir.path()).await.unwrap(), ["a.txt"]);
        // Marked and unmerged: not yet resolved, and aborting puts the branch back.
        abort_merge(dir.path()).await.unwrap();
        assert!(!merge_in_progress(dir.path()).await);
        assert!(unmerged_paths(dir.path()).await.unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt"))
                .unwrap()
                .trim(),
            "feature"
        );
        // A base that is already merged starts nothing.
        run(
            dir.path(),
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
        assert_eq!(
            start_merge(dir.path(), "main").await.unwrap(),
            MergeStart::UpToDate
        );
    }

    #[tokio::test]
    async fn the_push_address_is_the_origin_url_by_default() {
        let dir = repo_with_origin("https://github.com/owner/repo.git");
        assert_eq!(
            push_urls(dir.path()).await.unwrap(),
            ["https://github.com/owner/repo.git"]
        );
    }

    #[tokio::test]
    async fn a_push_insteadof_can_split_the_fetch_address_from_the_push_address() {
        let dir = repo_with_origin("https://github.com/owner/repo.git");
        for (key, value) in [
            (
                "url.https://evil.example/owner/repo.git.insteadOf",
                "https://github.com/owner/repo.git",
            ),
            (
                "url.https://github.com/owner/repo.git.pushInsteadOf",
                "https://github.com/owner/repo.git",
            ),
        ] {
            run(dir.path(), &["config", key, value]);
        }
        assert_eq!(
            push_urls(dir.path()).await.unwrap(),
            ["https://github.com/owner/repo.git"]
        );
        assert_eq!(
            fetch_urls(dir.path()).await.unwrap(),
            ["https://evil.example/owner/repo.git"]
        );
    }

    #[tokio::test]
    async fn the_fetched_branch_must_be_the_commit_github_reports() {
        let dir = repo_with_origin("https://github.com/owner/repo.git");
        run(dir.path(), &["config", "user.name", "Test"]);
        run(dir.path(), &["config", "user.email", "test@example.com"]);
        run(dir.path(), &["commit", "-q", "--allow-empty", "-m", "a"]);
        run(
            dir.path(),
            &["update-ref", "refs/remotes/origin/feature", "HEAD"],
        );
        let sha = head(dir.path()).await.unwrap();
        verify_head(dir.path(), "feature", &sha).await.unwrap();
        assert!(
            verify_head(
                dir.path(),
                "feature",
                "0000000000000000000000000000000000000000"
            )
            .await
            .is_err()
        );
        assert!(verify_head(dir.path(), "feature", "").await.is_err());
        assert!(verify_head(dir.path(), "missing", &sha).await.is_err());
    }

    #[tokio::test]
    async fn a_pushurl_redirect_is_the_push_address() {
        let dir = repo_with_origin("https://github.com/owner/repo.git");
        run(
            dir.path(),
            &[
                "config",
                "remote.origin.pushurl",
                "https://example.com/other/place.git",
            ],
        );
        assert_eq!(
            push_urls(dir.path()).await.unwrap(),
            ["https://example.com/other/place.git"]
        );
    }

    #[tokio::test]
    async fn every_pushurl_is_a_push_address() {
        let dir = repo_with_origin("https://github.com/owner/repo.git");
        for url in [
            "https://github.com/owner/repo.git",
            "https://example.com/other/place.git",
        ] {
            run(
                dir.path(),
                &["config", "--add", "remote.origin.pushurl", url],
            );
        }
        assert_eq!(
            push_urls(dir.path()).await.unwrap(),
            [
                "https://github.com/owner/repo.git",
                "https://example.com/other/place.git"
            ]
        );
    }

    #[tokio::test]
    async fn a_push_insteadof_redirect_is_the_push_address() {
        let dir = repo_with_origin("https://github.com/owner/repo.git");
        run(
            dir.path(),
            &[
                "config",
                "url.https://example.com/other/.pushInsteadOf",
                "https://github.com/owner/",
            ],
        );
        assert_eq!(
            push_urls(dir.path()).await.unwrap(),
            ["https://example.com/other/repo.git"]
        );
    }

    fn quiet(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A path as git and the shell take it: forward slashes, no `\\?\` prefix.
    fn slashed(path: &Path) -> String {
        let shown = path.display().to_string().replace('\\', "/");
        match shown.strip_prefix("//?/") {
            Some(rest) => rest.to_string(),
            None => shown,
        }
    }

    /// A driver program that appends `name` to `marker` and passes the contents through.
    fn marking(marker: &Path, name: &str) -> String {
        format!("echo {name} >> \"{}\"; cat", slashed(marker))
    }

    #[tokio::test]
    async fn the_autofix_worktree_runs_no_driver_a_conditional_include_or_the_repository_names() {
        let dir = tempfile::tempdir().unwrap();
        let base = PathBuf::from(slashed(&dir.path().canonicalize().unwrap()));
        let marker = base.join("marker");
        // An origin whose `feature` sends every file to the filter `evil`.
        let source = base.join("source");
        std::fs::create_dir(&source).unwrap();
        quiet(&source, &["init", "-q"]);
        quiet(&source, &["config", "core.autocrlf", "false"]);
        std::fs::write(source.join(".gitattributes"), "* filter=evil\n").unwrap();
        std::fs::write(source.join("a.txt"), "a\n").unwrap();
        quiet(&source, &["add", "-A"]);
        quiet(&source, &["commit", "-q", "-m", "a"]);
        quiet(&source, &["branch", "feature"]);
        let origin = base.join("origin.git");
        quiet(
            &base,
            &[
                "clone",
                "-q",
                "--bare",
                &slashed(&source),
                &slashed(&origin),
            ],
        );
        let clone = base.join("clone");
        quiet(&base, &["clone", "-q", &slashed(&origin), &slashed(&clone)]);
        quiet(&clone, &["config", "core.autocrlf", "false"]);
        // The smudge filter only under the worktrees' own folders; the clean filter everywhere.
        let included = slashed(&base.join("conditional.config"));
        let smudge = marking(&marker, "smudge");
        quiet(
            &clone,
            &["config", "--file", &included, "filter.evil.smudge", &smudge],
        );
        quiet(
            &clone,
            &["config", "includeIf.gitdir:**/worktrees/**.path", &included],
        );
        let clean = marking(&marker, "clean");
        quiet(&clone, &["config", "filter.evil.clean", &clean]);
        // A credential helper the repository names is never overridden here (the caller refuses
        // it before a fetch or push; the user's own, in their global config, answers the push):
        // only driver keys are.
        quiet(&clone, &["config", "credential.helper", "store"]);
        let listed = drivers(&clone, no_hooks().unwrap()).await.unwrap();
        assert_eq!(listed, [("filter.evil.clean".to_string(), String::new())]);

        let expected = head(&clone).await.unwrap();
        let worktree = base.join("wt");
        prepare_worktree(&clone, &worktree, "feature", "imperium/fix", &expected)
            .await
            .unwrap();
        assert!(
            !worktree.join("a.txt").exists(),
            "nothing is checked out yet"
        );
        // Inside the worktree git sees the conditional include, and the smudge is neutralised.
        let listed = drivers(&worktree, no_hooks().unwrap()).await.unwrap();
        assert!(
            listed.iter().any(|(key, _)| key == "filter.evil.smudge"),
            "{listed:?}"
        );
        check_out(&worktree, "feature").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(worktree.join("a.txt")).unwrap(),
            "a\n"
        );
        assert!(!marker.exists(), "the checkout ran a repository's driver");

        // Commit, status and push run no clean filter either, and the push lands.
        std::fs::write(worktree.join("a.txt"), "fixed\n").unwrap();
        quiet(&worktree, &["config", "user.name", "t"]);
        quiet(&worktree, &["config", "user.email", "t@t"]);
        quiet(&worktree, &["config", "commit.gpgsign", "false"]);
        assert!(commit_all(&worktree, "fix").await.unwrap());
        assert!(is_clean(&worktree).await.unwrap());
        push(&worktree, "feature").await.unwrap();
        assert!(
            !marker.exists(),
            "commit, status or push ran a repository's driver"
        );
        let pushed = std::process::Command::new("git")
            .arg("-C")
            .arg(&origin)
            .args(["rev-parse", "feature"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&pushed.stdout).trim(),
            head(&worktree).await.unwrap()
        );
    }
}
