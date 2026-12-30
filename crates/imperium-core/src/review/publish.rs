//! Publish reviewed changes as a commit or pull request.
use super::*;

/// `session.review_commit`: commits the files the session changed since the review's
/// checkpoint, in one repository, as they now are (rejected hunks are already reverted).
pub(crate) fn commit(
    state: &DaemonState,
    params: &SessionReviewCommitParams,
) -> Result<SessionReviewCommitResult, String> {
    let allowed = permitted(state, &params.session_id, COMMIT_TOOL)?;
    idle(state, &params.session_id)?;
    let context = context(state, &params.session_id, params.since)?
        .ok_or("this session has no checkpoints")?;
    let (index, repo) = find_repo(&context, &params.repo)?;
    // Everything the session changed since the checkpoint, as it now is: accepted hunks kept,
    // rejected ones already reverted, unreviewed ones included.
    let paths = session_paths(repo, &repo.checkpoint);
    if paths.is_empty() {
        return Err("the session changed nothing to commit in this repository".into());
    }
    if !allowed && !params.confirmed {
        return Ok(SessionReviewCommitResult {
            needs_confirmation: true,
            files: paths,
            ..SessionReviewCommitResult::default()
        });
    }
    if params.message.trim().is_empty() {
        return Err("a commit message is needed".into());
    }
    check_repository_config(&repo.top, Step::Commit, "commit")?;
    // A file git never knew that is gone again has nothing to commit (and git would refuse the
    // path).
    let known = run(command(&repo.top).args(["ls-files", "-z"]))?;
    let known: BTreeSet<&[u8]> = known.split(|byte| *byte == 0).collect();
    let paths: Vec<String> = paths
        .into_iter()
        .filter(|path| repo.working.contains_key(path) || known.contains(path.as_bytes()))
        .collect();
    if paths.is_empty() {
        return Err("the session changed nothing to commit in this repository".into());
    }
    // `add` stages the session's files; if anything after it fails, the index goes back to
    // exactly what it was, so changes the user had staged in those files are not lost.
    let snapshot = IndexSnapshot::take(&repo.top);
    let committed = (|| -> Result<(), String> {
        let mut add = command(&repo.top);
        add.args(["add", "-A", "--"]).args(&paths);
        run(&mut add)?;
        let mut staged = command(&repo.top);
        staged
            .args([
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--",
            ])
            .args(&paths);
        if run(&mut staged).is_ok() {
            return Err("nothing to commit: these changes are already committed".into());
        }
        let credits = crate::coauthors::staged(
            &repo.top,
            &state.journal_path(&params.session_id),
            state.settings().harness.commit_coauthors,
            &paths,
        );
        let message = credits.message(&params.message);
        let mut commit = command(&repo.top);
        commit
            .args(["commit", "--no-verify", "--quiet", "-m", &message, "--"])
            .args(&paths);
        run(&mut commit).map(|_| credits.committed())
    })();
    if let Err(error) = committed {
        // The index goes back; if it cannot, the error says so rather than hiding it.
        return Err(match snapshot.restore() {
            Ok(()) => error,
            Err(note) => format!("{error} (and the index could not be put back: {note})"),
        });
    }
    let head = safe_git::head(&repo.top).unwrap_or_default();
    // What was committed is reviewed: the base becomes the working tree.
    let mut files = repo.base.clone();
    for path in &paths {
        match repo.working.get(path) {
            Some(entry) => files.insert(path.clone(), entry.clone()),
            None => files.remove(path),
        };
    }
    set_base(state, &params.session_id, &context, index, repo, &files)?;
    Ok(SessionReviewCommitResult {
        committed: true,
        needs_confirmation: false,
        commit: Some(head),
        files: paths,
    })
}

/// A copy of a repository's index file, to put back when a step that stages files fails.
pub(super) struct IndexSnapshot {
    pub(super) path: Option<PathBuf>,
    /// The index file's bytes; `None` when there was no index file.
    pub(super) bytes: Option<Vec<u8>>,
}

impl IndexSnapshot {
    pub(super) fn take(top: &Path) -> Self {
        let mut locate = command(top);
        locate.args(["rev-parse", "--git-path", "index"]);
        let path = run(&mut locate)
            .ok()
            .and_then(|out| String::from_utf8(out).ok())
            .map(|path| top.join(path.trim()));
        let bytes = path.as_ref().and_then(|path| std::fs::read(path).ok());
        Self { path, bytes }
    }

    /// Puts the index back: the saved bytes are written to a file beside it and renamed over it,
    /// so a failure part-way leaves the index as it is rather than half written; an index that
    /// did not exist is removed.
    pub(super) fn restore(self) -> Result<(), String> {
        let Some(path) = self.path else {
            return Ok(());
        };
        match self.bytes {
            Some(bytes) => {
                let temporary = path.with_file_name("index.imperium-restore");
                std::fs::write(&temporary, bytes)
                    .and_then(|()| std::fs::rename(&temporary, &path))
                    .map_err(|error| {
                        let _ = std::fs::remove_file(&temporary);
                        format!("{}: {error}", path.display())
                    })
            }
            None => match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(format!("{}: {error}", path.display()))
                }
                _ => Ok(()),
            },
        }
    }
}

/// `gh`: the one set for tests, else the one on the PATH, if there is one.
pub(super) fn find_gh(state: &DaemonState) -> Option<PathBuf> {
    if let Some(gh) = state.gh_override() {
        return Some(gh);
    }
    let names: &[&str] = if cfg!(windows) {
        &["gh.exe", "gh.cmd", "gh"]
    } else {
        &["gh"]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

/// The shell the shown commands are written for: PowerShell on Windows, a POSIX shell
/// elsewhere.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Shell {
    Posix,
    PowerShell,
}

impl Shell {
    fn here() -> Self {
        if cfg!(windows) {
            Shell::PowerShell
        } else {
            Shell::Posix
        }
    }
}

/// Quotes a word for `shell`: plain when it is only safe characters, else in single quotes,
/// inside which nothing is expanded. A POSIX `'` becomes `'\''`; PowerShell doubles every
/// single quote it accepts, typographic ones included, and quotes a word that starts with `@`
/// (splatting there).
pub(super) fn quoted(word: &str, shell: Shell) -> String {
    let splat = shell == Shell::PowerShell && word.starts_with('@');
    if !word.is_empty()
        && !splat
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@".contains(c))
    {
        return word.to_string();
    }
    match shell {
        Shell::Posix => format!("'{}'", word.replace('\'', r"'\''")),
        Shell::PowerShell => {
            let mut out = String::from("'");
            for c in word.chars() {
                out.push(c);
                if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                    out.push(c);
                }
            }
            out.push('\'');
            out
        }
    }
}

/// The push's arguments: the branch only, never submodules (whose own config would run).
pub(super) fn push_args(refspec: &str) -> Vec<&str> {
    vec![
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "protocol.file.allow=never",
        "push",
        "--quiet",
        "--recurse-submodules=no",
        "-u",
        "--",
        "origin",
        refspec,
    ]
}

/// The commands that push the branch and open the pull request, to run by hand: the body is
/// read from `body_file`, and every other value is quoted for `shell`.
pub(super) fn shown_commands(
    shell: Shell,
    branch: &str,
    title: &str,
    body_file: &Path,
    base: Option<&str>,
) -> String {
    let refspec = format!("refs/heads/{branch}");
    let mut create = format!(
        "gh pr create --head {} --title {} --body-file {}",
        quoted(branch, shell),
        quoted(title, shell),
        quoted(&body_file.display().to_string(), shell)
    );
    if let Some(base) = base {
        create.push_str(&format!(" --base {}", quoted(base, shell)));
    }
    format!(
        "git push --recurse-submodules=no -u origin -- {}\n{create}",
        quoted(&refspec, shell)
    )
}

/// `gh pr create` for the branch, with nothing from the repository's config able to run in
/// the git it starts: hooks (pointed at `no_hooks`, an empty folder) and fsmonitor off through
/// `GIT_CONFIG_*`, and git's own variables from the daemon's surroundings dropped.
pub(super) fn gh_command(
    gh: &Path,
    top: &Path,
    branch: &str,
    title: &str,
    base: Option<&str>,
    no_hooks: &Path,
) -> std::process::Command {
    let mut command = std::process::Command::new(gh);
    command
        .current_dir(top)
        .args(["pr", "create", "--head", branch, "--title", title])
        .args(["--body-file", "-"]);
    if let Some(base) = base {
        command.args(["--base", base]);
    }
    for name in crate::safe_git::DROPPED_ENV {
        command.env_remove(name);
    }
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_COUNT", "5")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", "false")
        .env("GIT_CONFIG_KEY_1", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_1", no_hooks)
        // Submodules are never entered (their own config would run).
        .env("GIT_CONFIG_KEY_2", "submodule.recurse")
        .env("GIT_CONFIG_VALUE_2", "false")
        .env("GIT_CONFIG_KEY_3", "diff.ignoreSubmodules")
        .env("GIT_CONFIG_VALUE_3", "all")
        .env("GIT_CONFIG_KEY_4", "push.recurseSubmodules")
        .env("GIT_CONFIG_VALUE_4", "no")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

/// The pull request's body: the user's text with the evidence after it, keys masked. Evidence text
/// goes in fenced blocks whose fence is longer than any run of backticks inside, so it cannot break
/// out of the markdown or mention anyone. Evidence files (screenshots) are never attached.
pub(super) fn pull_request_body(body: &str, evidence: &[PrEvidence]) -> String {
    let mut out = body.to_string();
    if !evidence.is_empty() {
        out.push_str("\n\n## Evidence\n");
        for item in evidence {
            let mut text = format!("[{}] {}", item.kind, item.title.replace(['\r', '\n'], " "));
            if let Some(detail) = &item.detail {
                text.push('\n');
                text.push_str(detail);
            }
            let longest = text
                .split(|c| c != '`')
                .map(str::len)
                .max()
                .unwrap_or_default();
            let fence = "`".repeat(longest.max(2) + 1);
            out.push_str(&format!("\n{fence}text\n{text}\n{fence}\n"));
        }
    }
    imperium_api::secrets::mask_keys(&out).into_owned()
}

/// `session.review_pull_request`: pushes the repository's current branch and opens a pull
/// request with `gh`. Without `gh`, it returns the commands to run instead.
///
/// `before_push` runs with the branch just before the push and may refuse it: the daemon turns
/// GitHub's auto-merge off first when this session's bound pull request is on that branch.
pub(crate) fn pull_request(
    state: &DaemonState,
    params: &SessionReviewPullRequestParams,
    before_push: &dyn Fn(&str) -> Result<(), String>,
) -> Result<SessionReviewPullRequestResult, String> {
    let allowed = permitted(state, &params.session_id, PULL_REQUEST_TOOL)?;
    idle(state, &params.session_id)?;
    let checkpoints = state
        .checkpoints_of(&params.session_id)
        .ok_or("this session has no checkpoints")?;
    let top = PathBuf::from(&params.repo);
    if !checkpoints.repositories().contains(&top) {
        return Err(format!(
            "{} is not one of the session's repositories",
            params.repo
        ));
    }
    // In full, then without `refs/heads/`: `--short` can answer `heads/x` when a tag `x` exists.
    let branch = run(command(&top).args(["symbolic-ref", "--quiet", "HEAD"]))
        .ok()
        .and_then(|out| text(&out).strip_prefix("refs/heads/").map(str::to_string))
        .ok_or("HEAD is not on a branch; commit on a branch first")?;
    let base = params.base.as_deref().filter(|base| !base.is_empty());
    // Read as options by git or gh otherwise.
    if branch.starts_with('-') || base.is_some_and(|base| base.starts_with('-')) {
        return Err("a branch name starting with '-' cannot be pushed from here".into());
    }
    if params.title.trim().is_empty() {
        return Err("a pull request title is needed".into());
    }
    // The body goes in a file, so the shown commands carry only short, quoted values.
    let records = crate::checkpoints::records_dir(state.data_dir(), &params.session_id);
    std::fs::create_dir_all(&records).map_err(|error| error.to_string())?;
    let body_file = records.join("pull-request-body.md");
    let body = pull_request_body(&params.body, &params.evidence);
    std::fs::write(&body_file, &body).map_err(|error| error.to_string())?;
    let shown = shown_commands(
        Shell::here(),
        &branch,
        params.title.trim(),
        &body_file,
        base,
    );
    let Some(gh) = find_gh(state) else {
        return Ok(SessionReviewPullRequestResult {
            branch,
            command: shown,
            ..SessionReviewPullRequestResult::default()
        });
    };
    if !allowed && !params.confirmed {
        return Ok(SessionReviewPullRequestResult {
            needs_confirmation: true,
            branch,
            command: shown,
            ..SessionReviewPullRequestResult::default()
        });
    }
    check_repository_config(&top, Step::Push, "push and open the pull request")?;
    before_push(&branch)?;
    let refspec = format!("refs/heads/{branch}");
    run(command(&top)
        // Network transports only: never `file` or `ext` (a local program).
        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git")
        .args(push_args(&refspec)))?;
    let no_hooks = records.join("no-hooks");
    std::fs::create_dir_all(&no_hooks).map_err(|error| error.to_string())?;
    let mut gh = gh_command(&gh, &top, &branch, params.title.trim(), base, &no_hooks);
    let out = run_with_input(&mut gh, body.into_bytes())
        .map_err(|error| error.replacen("git ", "gh ", 1))?;
    let url = String::from_utf8_lossy(&out)
        .lines()
        .rev()
        .find(|line| line.starts_with("http"))
        .map(str::to_string);
    // The pull request is the session's own: follow it, through the same origin check as
    // `pull_requests.bind`. A link that is not a GitHub pull request of the origin is not bound.
    if let Some(url) = &url
        && let Err(reason) = state
            .pr_monitor()
            .bind_opened(state, &params.session_id, url)
    {
        tracing::info!(session = %params.session_id, %reason, "the new pull request was not bound");
    }
    Ok(SessionReviewPullRequestResult {
        opened: true,
        needs_confirmation: false,
        url,
        branch,
        command: shown,
    })
}
