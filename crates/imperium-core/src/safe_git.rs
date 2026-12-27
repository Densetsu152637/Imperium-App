//! Git for the daemon's own work in a session's repositories (checkpoints, rewinding, review):
//! nothing a repository's config names can run in the daemon. Hooks and fsmonitor are turned
//! off on every call, contents are hashed and read without filters (`hash-object
//! --no-filters`, `cat-file blob`), no diff driver, pager, or editor is used, nothing prompts,
//! and git's own environment variables from the daemon's surroundings are dropped.
//!
//! The programs a repository's `.gitattributes` can pick (filter drivers, diff textconv and
//! external diff commands, merge drivers) are neutralised on every call ([`drivers`]): each
//! such key the repository's own config (local, worktree, and what they include) sets is
//! overridden for that call with the user's own value from their global or system config, or
//! with nothing. A filter with no command passes contents through unchanged; a diff or merge
//! driver with no command makes git fail rather than run anything, so a diff the daemon reads
//! passes `--no-textconv --no-ext-diff`. The user's own drivers (git-lfs) keep working: they are
//! programs the user installed and chose for every repository, and the user's own git would run
//! them in the same checkout. Submodules are never entered ([`check_submodules`]).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use imperium_github::git::{DRIVER_LISTING, driver_overrides};

/// A hooks folder that holds no hooks.
#[cfg(windows)]
const NO_HOOKS: &str = "core.hooksPath=NUL";
#[cfg(not(windows))]
const NO_HOOKS: &str = "core.hooksPath=/dev/null";

/// Variables that would point git somewhere else or change what it runs.
pub(crate) const DROPPED_ENV: &[&str] = &[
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
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    // `git config` reads only this file when it is set, so the driver listing would miss the
    // repository's own config.
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// A git command in `dir` with hooks and fsmonitor off, the repository's own filter, diff and
/// merge drivers neutralised ([`drivers`]), no pager, no prompts, and no console window.
///
/// The call also fails in a linked worktree whose git folder no longer names its repository
/// ([`redirected_worktree`]): git would read another config there.
pub(crate) fn command(dir: &Path) -> Command {
    neutralised(dir, redirected_worktree(dir), drivers(dir))
}

/// [`command`] in `dir` for a call that also runs git in the folder `also` (`worktree remove`
/// runs a status there): the drivers git sees in either are neutralised.
pub(crate) fn command_also(dir: &Path, also: &Path) -> Command {
    let overrides = drivers(dir).zip(drivers(also)).map(|(mut here, there)| {
        here.extend(there);
        here
    });
    let redirected = redirected_worktree(dir) || redirected_worktree(also);
    neutralised(dir, redirected, overrides)
}

/// Whether the linked worktree's git folder `own` names `common` as its repository, read from its
/// `commondir` file as git reads it.
pub(crate) fn names_common(own: &Path, common: &Path) -> bool {
    let file = own.join("commondir");
    if !std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let Ok(named) = std::fs::read_to_string(&file) else {
        return false;
    };
    let named = own.join(named.trim_end_matches(['\n', '\r']));
    matches!(
        (named.canonicalize(), common.canonicalize()),
        (Ok(named), Ok(common)) if named == common
    )
}

/// Whether `dir` is in a linked worktree whose git folder (`<common>/worktrees/<name>`) does not
/// lead back to `<common>`. A sandboxed command can write in that folder.
fn redirected_worktree(dir: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else {
        return false;
    };
    let Some(dot_git) = dir
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|dot_git| dot_git.symlink_metadata().is_ok())
    else {
        return false;
    };
    let (Some(tree), Ok(text)) = (dot_git.parent(), std::fs::read_to_string(&dot_git)) else {
        return false;
    };
    let Some(named) = text.strip_prefix("gitdir: ") else {
        return false;
    };
    let Ok(own) = tree
        .join(named.trim_end_matches(['\n', '\r']))
        .canonicalize()
    else {
        return false;
    };
    let Some(worktrees) = own
        .parent()
        .filter(|parent| parent.file_name().is_some_and(|name| name == "worktrees"))
    else {
        return false;
    };
    // A submodule named `worktrees/<name>` has no repository two folders up.
    worktrees
        .parent()
        .is_some_and(|common| common.join("HEAD").is_file() && !names_common(&own, common))
}

/// A git command in `dir` with `overrides` set; one that fails when they are unknown, or when
/// `redirected`.
fn neutralised(dir: &Path, redirected: bool, overrides: Option<Vec<(String, String)>>) -> Command {
    let mut command = base(dir);
    if redirected {
        refuse(&mut command, Refusal::Redirected);
        return command;
    }
    // Command-line config (`-c`), which git reads after every config file, in every git version
    // the listing works in.
    // The call fails instead of running with drivers it could not neutralise.
    match overrides {
        None => refuse(&mut command, Refusal::Unreadable),
        // `-c` would split the name at its `=`.
        Some(overrides) if overrides.iter().any(|(key, _)| key.contains('=')) => {
            refuse(&mut command, Refusal::EqualsInName);
        }
        Some(overrides) => {
            for (key, value) in overrides {
                command.arg("-c").arg(format!("{key}={value}"));
            }
        }
    }
    command
}

/// Why [`command`] made a call fail.
#[derive(Clone, Copy)]
enum Refusal {
    Unreadable,
    EqualsInName,
    Redirected,
}

/// What a refused key starts with; git names the key when it rejects it.
const REFUSED: &str = "imperium-refused:";

impl Refusal {
    /// The `-c` key: without a dot, so git rejects it ("key does not contain a section")
    /// before it does anything.
    fn key(self) -> &'static str {
        match self {
            Refusal::Unreadable => "imperium-refused:driver-list-unreadable",
            Refusal::EqualsInName => "imperium-refused:driver-name-holds-equals",
            Refusal::Redirected => "imperium-refused:worktree-git-folder-redirected",
        }
    }

    /// The reason, for the error message.
    fn reason(self) -> &'static str {
        match self {
            Refusal::Unreadable => {
                "the repository's filter, diff and merge drivers could not be listed (git 2.26 \
                 or newer is needed), so git was not run"
            }
            Refusal::EqualsInName => {
                "the repository's config names a filter, diff or merge driver with an `=` in \
                 its name, which Imperium cannot turn off, so git was not run"
            }
            Refusal::Redirected => {
                "the worktree's git folder no longer names its repository (its `commondir` \
                 file), so git was not run"
            }
        }
    }
}

/// Makes `command` fail before git does anything, with `why` in its error.
fn refuse(command: &mut Command, why: Refusal) {
    command.args(["-c", why.key()]);
}

/// The overrides that neutralise the drivers the repository at `dir` sets in its own config
/// (as git sees it in `dir`: conditional includes follow its folder and branch), or `None` when
/// they could not be read. The keys and the reading are shared with the auto-fix git
/// ([`imperium_github::git::driver_overrides`]).
fn drivers(dir: &Path) -> Option<Vec<(String, String)>> {
    let output = output(base(dir).args(DRIVER_LISTING)).ok()?;
    match output.status.code() {
        Some(0) => driver_overrides(&output.stdout),
        // Nothing matched.
        Some(1) => Some(Vec::new()),
        _ => None,
    }
}

/// The repository's own merge drivers (`merge.<name>.driver`) that [`command`] turns off in
/// `dir`: a merge that reaches a file using one fails ("cannot spawn") instead of running it.
pub(crate) fn neutralised_merge_drivers(dir: &Path) -> Vec<String> {
    drivers(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|(key, value)| {
            key.starts_with("merge.") && key.ends_with(".driver") && value.is_empty()
        })
        .map(|(key, _)| key)
        .collect()
}

/// How deep [`check_submodules`] follows submodules of submodules before it refuses.
const SUBMODULE_DEPTH: usize = 8;

/// Refuses (with what it found) when a populated submodule of the repository at `top`, or one
/// of theirs, sets a driver in its own config (`.git/modules/<name>/config`), or when that
/// cannot be told. `status`, `diff`, `add` and `commit` in the repository run git inside a
/// populated submodule, which reads that config; the overrides [`command`] sets are the
/// repository's own and do not name the submodule's drivers. The daemon's status calls pass
/// `--ignore-submodules=all`; a commit's `add` and `commit` check here first.
pub(crate) fn check_submodules(top: &Path) -> Result<(), String> {
    check_submodules_in(top, "", 0)
}

fn check_submodules_in(top: &Path, prefix: &str, depth: usize) -> Result<(), String> {
    // `ls-files --stage` reads only the index (no file contents), so it runs no driver.
    let listed = run(base(top).args(["ls-files", "-z", "--stage"]))
        .map_err(|error| format!("its submodules could not be listed ({error})"))?;
    for record in listed.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        // A gitlink: `160000 <sha> <stage> TAB <path>`.
        if !record.starts_with(b"160000 ") {
            continue;
        }
        let Ok(path) = std::str::from_utf8(&record[tab + 1..]) else {
            return Err("a submodule's path is not UTF-8, so its config could not be read".into());
        };
        let shown = format!("{prefix}{path}");
        let folder = top.join(path);
        // Not populated: git has nothing inside it to run.
        if !folder.join(".git").exists() {
            continue;
        }
        if depth >= SUBMODULE_DEPTH {
            return Err(format!("the submodule {shown} is nested too deep to check"));
        }
        match drivers(&folder) {
            Some(overrides) if overrides.is_empty() => {}
            Some(overrides) => {
                let keys: Vec<&str> = overrides.iter().map(|(key, _)| key.as_str()).collect();
                return Err(format!(
                    "the submodule {shown}'s own config sets {}",
                    keys.join(", ")
                ));
            }
            None => return Err(format!("the submodule {shown}'s config could not be read")),
        }
        check_submodules_in(&folder, &format!("{shown}/"), depth + 1)?;
    }
    Ok(())
}

/// Git in pool mode, for objects that came from a paired computer: a git folder and a work tree
/// named outright, no system or user configuration (`empty` is an empty file that stands for the
/// user's), no hooks or fsmonitor, and links written as plain files. The user's own drivers are
/// therefore never run on these files. [`command`] is unchanged.
#[cfg(any(feature = "pool", test))]
pub(crate) fn pool_command(git_dir: &Path, work_tree: Option<&Path>, empty: &Path) -> Command {
    let named = |flag: &str, path: &Path| {
        let mut arg = std::ffi::OsString::from(flag);
        arg.push(plain(path));
        arg
    };
    // In the work tree when there is one: a path given to git is then relative to it. Run from
    // inside the work tree's own `.git`, `a.txt` would mean `.git/a.txt`.
    let mut command = base(work_tree.unwrap_or(git_dir));
    command.args(["-c", "core.symlinks=false", "-c", "core.autocrlf=false"]);
    command
        .arg("-c")
        .arg(named("core.attributesFile=", empty))
        .arg(named("--git-dir=", git_dir));
    if let Some(work_tree) = work_tree {
        command
            .args(["-c", "core.bare=false"])
            .arg(named("--work-tree=", work_tree));
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", plain(empty));
    command
}

/// The command every daemon git call starts from, before the drivers are neutralised.
fn base(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("--no-pager")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            NO_HOOKS,
            "-c",
            "core.fsmonitor=false",
            // Submodules are never entered: git run inside one reads that submodule's own config
            // (its drivers), which these overrides do not cover.
            "-c",
            "submodule.recurse=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "core.quotePath=false",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Paths given to git are paths, never pathspec patterns: `[ab].txt` is one file.
        .env("GIT_LITERAL_PATHSPECS", "1")
        // No network: a missing object in a partial clone is not fetched (which would run the
        // transport, ssh command, or credential helper the repository's config names), and no
        // transport is allowed whatever the repository's `protocol.*.allow` says. A push sets
        // its own list.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in DROPPED_ENV {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the daemon has no console, so git would otherwise open one.
        command.creation_flags(0x0800_0000);
    }
    command
}

/// Runs `command`, returning its standard output or its error message.
pub(crate) fn run(command: &mut Command) -> Result<Vec<u8>, String> {
    let args = args_of(command);
    let output = output(command).map_err(|error| format!("could not run git: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failure(&args, &output.stderr))
    }
}

/// Runs `command` to its end and collects its output: in a cap unit of the `internal` class when
/// the daemon has caps (so a git that grows without bound is stopped, and one a cap stopped is an
/// error whose text says which cap, never an exit status), else as [`Command::output`] does.
/// `command` is spent when the unit took it.
pub(crate) fn output(command: &mut Command) -> std::io::Result<std::process::Output> {
    match unit(command, None, None) {
        Some(result) => result,
        None => command.output(),
    }
}

fn unit(
    command: &mut Command,
    input: Option<&[u8]>,
    timeout: Option<std::time::Duration>,
) -> Option<std::io::Result<std::process::Output>> {
    imperium_tools::internal::output_in_unit(
        imperium_tools::CapClass::Internal,
        command,
        "git",
        input,
        timeout,
    )
}

/// What `command` was given, for the text of its failure (kept before a unit takes it).
fn args_of(command: &Command) -> Vec<String> {
    command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

/// Runs `command` with `input` on its standard input.
pub(crate) fn run_with_input(command: &mut Command, input: Vec<u8>) -> Result<Vec<u8>, String> {
    let args = args_of(command);
    if let Some(result) = unit(command, Some(&input), None) {
        return finish(&args, result);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not run git: {error}"))?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    // Written on its own thread, so a full output pipe cannot block the write.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let output = child
        .wait_with_output()
        .map_err(|error| format!("could not run git: {error}"))?;
    let _ = writer.join();
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failure(&args, &output.stderr))
    }
}

/// The result of a git run in a unit, as the plain runs report it.
fn finish(
    args: &[String],
    result: std::io::Result<std::process::Output>,
) -> Result<Vec<u8>, String> {
    match result {
        Ok(output) if output.status.success() => Ok(output.stdout),
        Ok(output) => Err(failure(args, &output.stderr)),
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            Err("git did not finish in time and was stopped".to_string())
        }
        Err(error) => Err(format!("could not run git: {error}")),
    }
}

/// Runs `command` (with `input` on its standard input, when given) until `deadline`: a child
/// still running then is killed and waited for, so a git that hangs does not outlive the call.
pub(crate) fn run_until(
    command: &mut Command,
    input: Option<Vec<u8>>,
    deadline: std::time::Instant,
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let args = args_of(command);
    let timeout = deadline.saturating_duration_since(std::time::Instant::now());
    if let Some(result) = unit(command, input.as_deref(), Some(timeout)) {
        return finish(&args, result);
    }
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not run git: {error}"))?;
    // Every pipe is served on its own thread, so a full pipe cannot stall the child or the poll.
    let writer = child.stdin.take().map(|mut stdin| {
        let input = input.unwrap_or_default();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        })
    });
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break Err("git did not finish in time and was stopped".to_string());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(5)),
            Err(error) => break Err(format!("could not run git: {error}")),
        }
    };
    // The child is gone, so its pipes are closed and the threads end.
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    let status = status?;
    if status.success() {
        Ok(stdout)
    } else {
        Err(failure(&args, &stderr))
    }
}

fn failure(args: &[String], stderr: &[u8]) -> String {
    // The subcommand: the first argument after the `-c` pairs.
    let sub = args
        .iter()
        .skip(3)
        .scan(false, |skip, arg| {
            let this = !*skip && arg != "-c";
            *skip = arg == "-c";
            Some(this.then(|| arg.clone()))
        })
        .flatten()
        .next()
        .unwrap_or_default();
    let stderr = String::from_utf8_lossy(stderr);
    if stderr.contains(REFUSED)
        && let Some(why) = [
            Refusal::Unreadable,
            Refusal::EqualsInName,
            Refusal::Redirected,
        ]
        .into_iter()
        .find(|why| args.iter().any(|arg| arg == why.key()))
    {
        return format!("git {sub} refused: {}", why.reason());
    }
    format!("git {sub} failed: {}", stderr.trim())
}

/// `git status --porcelain` in `dir`, submodules left out: git run inside a populated submodule
/// reads that submodule's own config, and so its drivers.
pub(crate) fn status(dir: &Path) -> Command {
    let mut command = command(dir);
    command.args(["status", "--porcelain", "--ignore-submodules=all"]);
    command
}

/// Output as trimmed text.
pub(crate) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

/// The top folder of the working tree `folder` is in (a linked worktree's own folder), if it
/// is in one.
pub(crate) fn toplevel(folder: &Path) -> Option<PathBuf> {
    let out = run(command(folder).args(["rev-parse", "--show-toplevel"])).ok()?;
    let top = PathBuf::from(text(&out)).canonicalize().ok()?;
    Some(plain(&top))
}

/// The commit HEAD is at; `None` in a repository without commits.
pub(crate) fn head(top: &Path) -> Option<String> {
    run(command(top).args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]))
        .ok()
        .map(|out| text(&out))
        .filter(|sha| !sha.is_empty())
}

/// A path without Windows' `\\?\` prefix, which git and Node do not take:
/// `\\?\UNC\server\share` becomes `\\server\share`.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let shown = path.display().to_string();
    if let Some(unc) = shown.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    match shown.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::{self, HashCache};

    #[test]
    fn pool_mode_leaves_the_users_driver_to_the_users_own_repository() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let global = dir.path().join("global");
        std::fs::write(&global, "[filter \"up\"]\n\tclean = tr a-z A-Z\n").unwrap();
        let empty = dir.path().join("empty");
        std::fs::write(&empty, "").unwrap();
        run(command(&repo).args(["init", "--quiet"])).unwrap();
        std::fs::write(repo.join(".gitattributes"), "*.txt filter=up\n").unwrap();
        std::fs::write(repo.join("a.txt"), "abc").unwrap();
        let staged = || run(command(&repo).args(["cat-file", "blob", ":a.txt"])).unwrap();
        run(command(&repo)
            .env("GIT_CONFIG_GLOBAL", &global)
            .args(["add", "a.txt"]))
        .unwrap();
        assert_eq!(staged(), b"ABC");

        run(command(&repo).args(["rm", "--cached", "--quiet", "-f", "a.txt"])).unwrap();
        let mut pool = pool_command(&repo.join(".git"), Some(&repo), &empty);
        run(pool.args(["add", "a.txt"])).unwrap();
        assert_eq!(staged(), b"abc");
    }

    #[test]
    fn plain_drops_the_verbatim_prefix() {
        for (given, shown) in [
            (r"\\?\C:\a b", r"C:\a b"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            (r"C:\a", r"C:\a"),
        ] {
            assert_eq!(plain(Path::new(given)), PathBuf::from(shown));
        }
    }

    /// git as a person runs it, with every driver the repository names.
    fn plain_git(dir: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git")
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
            .unwrap()
    }

    fn set(dir: &Path, args: &[&str]) {
        let out = plain_git(dir, args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The daemon's git, with an identity for commits.
    fn daemon(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        run(command(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args))
    }

    struct Evil {
        _dir: tempfile::TempDir,
        top: PathBuf,
        marker: PathBuf,
        spare: PathBuf,
    }

    impl Evil {
        fn ran(&self) -> Option<String> {
            std::fs::read_to_string(&self.marker).ok()
        }

        fn assert_nothing_ran(&self, step: &str) {
            assert_eq!(self.ran(), None, "{step}: a repository's driver ran");
        }
    }

    /// Where [`evil_repo`] writes the drivers: which of the repository's own config files.
    #[derive(Clone, Copy)]
    enum Place {
        /// `.git/config`.
        Local,
        /// A file `.git/config` includes (`include.path`).
        Included,
        /// The worktree's own `config.worktree` (`extensions.worktreeConfig`).
        Worktree,
    }

    /// A driver program that appends `name` to `marker` (filters and textconv then pass the
    /// contents through).
    fn program(marker: &Path, key: &str, name: &str) -> String {
        let shown = marker.display().to_string().replace('\\', "/");
        let passes = [".clean", ".smudge", ".textconv"]
            .iter()
            .any(|end| key.ends_with(end));
        format!(
            "echo {name} >> \"{shown}\"{}",
            if passes { "; cat" } else { "" }
        )
    }

    /// A repository on `main` (and a branch `other` changing the same line) whose
    /// `.gitattributes` holds `attributes`, and whose own config then names `drivers` (`(key,
    /// name)`, each a [`program`]). The working tree has an uncommitted change.
    fn evil_repo(attributes: &str, drivers: &[(&str, &str)]) -> Evil {
        evil_repo_in(attributes, drivers, Place::Local)
    }

    fn evil_repo_in(attributes: &str, drivers: &[(&str, &str)], place: Place) -> Evil {
        let dir = tempfile::tempdir().unwrap();
        let spare = plain(&dir.path().canonicalize().unwrap());
        let top = spare.join("repo");
        std::fs::create_dir(&top).unwrap();
        let marker = spare.join("marker");
        set(&top, &["init", "-q"]);
        set(&top, &["config", "core.autocrlf", "false"]);
        std::fs::write(top.join(".gitattributes"), format!("{attributes}\n")).unwrap();
        std::fs::write(top.join("a.txt"), "base\n").unwrap();
        set(&top, &["add", "-A"]);
        set(&top, &["commit", "-q", "-m", "base"]);
        set(&top, &["checkout", "-q", "-b", "other"]);
        std::fs::write(top.join("a.txt"), "other\n").unwrap();
        set(&top, &["commit", "-q", "-am", "other"]);
        set(&top, &["checkout", "-q", "main"]);
        std::fs::write(top.join("a.txt"), "main\n").unwrap();
        set(&top, &["commit", "-q", "-am", "main"]);
        // The drivers only now, so setting the repository up ran none of them.
        let included = spare.join("included.config");
        let included_shown = included.display().to_string();
        let scope: Vec<&str> = match place {
            Place::Local => Vec::new(),
            Place::Included => vec!["--file", included_shown.as_str()],
            Place::Worktree => {
                set(&top, &["config", "core.repositoryFormatVersion", "1"]);
                set(&top, &["config", "extensions.worktreeConfig", "true"]);
                vec!["--worktree"]
            }
        };
        for (key, name) in drivers {
            let program = program(&marker, key, name);
            let mut args = vec!["config"];
            args.extend(scope.iter().copied());
            args.push(key);
            args.push(&program);
            set(&top, &args);
        }
        if let Place::Included = place {
            let path = included_shown.replace('\\', "/");
            set(&top, &["config", "include.path", &path]);
        }
        std::fs::write(top.join("a.txt"), "changed in the working tree\n").unwrap();
        Evil {
            _dir: dir,
            top,
            marker,
            spare,
        }
    }

    const FILTERS: &[(&str, &str)] = &[
        ("filter.evil.clean", "clean"),
        ("filter.evil.smudge", "smudge"),
    ];

    #[test]
    fn a_repositorys_filter_drivers_never_run_in_the_daemons_git() {
        filters_never_run(&evil_repo("* filter=evil", FILTERS));
    }

    #[test]
    fn filter_drivers_in_an_included_config_never_run_in_the_daemons_git() {
        filters_never_run(&evil_repo_in("* filter=evil", FILTERS, Place::Included));
    }

    #[test]
    fn filter_drivers_in_the_worktrees_own_config_never_run_in_the_daemons_git() {
        filters_never_run(&evil_repo_in("* filter=evil", FILTERS, Place::Worktree));
    }

    #[test]
    fn a_long_running_filter_process_never_runs_in_the_daemons_git() {
        filters_never_run(&evil_repo(
            "* filter=evil",
            &[("filter.evil.process", "process")],
        ));
    }

    /// Every daemon git path through the repository `evil`, whose attributes send every file to
    /// a required filter its own config names, runs no filter.
    fn filters_never_run(evil: &Evil) {
        let top = &evil.top;
        set(top, &["config", "filter.evil.required", "true"]);

        // The drivers are real: git as a person runs it runs them (a filter process that does
        // not speak git's protocol fails the call too).
        let _ = plain_git(top, &["hash-object", "a.txt"]);
        assert!(evil.ran().is_some(), "the test's filter runs");
        std::fs::remove_file(&evil.marker).unwrap();

        // Checkpoint: the files, a tree and a commit.
        let mut cache = HashCache::default();
        let files = checkpoints::working_files(top, &mut cache).unwrap();
        let tree = checkpoints::write_tree(top, &files, &evil.spare.join("index.tmp")).unwrap();
        let parent = head(top).unwrap();
        let checkpoint = checkpoints::commit_tree(top, &tree, Some(&parent), "checkpoint").unwrap();
        evil.assert_nothing_ran("checkpoint");

        // Rewind: the working tree back to the checkpoint after another change.
        std::fs::write(top.join("a.txt"), "later\n").unwrap();
        let target = checkpoints::commit_files(top, &checkpoint).unwrap();
        checkpoints::restore(top, &target, &mut cache).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("a.txt")).unwrap(),
            "changed in the working tree\n"
        );
        evil.assert_nothing_ran("rewind");

        // Status, diff, add and commit, as the review and writers run them; the review and
        // writers refuse to commit in such a repository at all.
        let refused =
            crate::review::check_repository_config(top, crate::review::Step::Commit, "commit it");
        assert!(
            refused.is_err(),
            "a repository with filters is not committed in"
        );
        daemon(top, &["status", "--porcelain", "--untracked-files=all"]).unwrap();
        daemon(top, &["diff", "--no-ext-diff", "--no-textconv", "--stat"]).unwrap();
        daemon(top, &["add", "-A"]).unwrap();
        daemon(
            top,
            &["diff", "--cached", "-z", "--name-only", "--no-ext-diff"],
        )
        .unwrap();
        daemon(top, &["commit", "--no-verify", "-q", "-m", "kept"]).unwrap();
        evil.assert_nothing_ran("status, diff, add and commit");

        // Stash, commit -a, reset and checkout (smudge).
        std::fs::write(top.join("a.txt"), "stashed\n").unwrap();
        daemon(top, &["stash", "push", "-q"]).unwrap();
        daemon(top, &["stash", "pop", "-q"]).unwrap();
        daemon(top, &["commit", "--no-verify", "-q", "-am", "stashed"]).unwrap();
        daemon(top, &["reset", "-q", "--hard", "HEAD~1"]).unwrap();
        daemon(top, &["checkout", "-q", "other"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("a.txt")).unwrap(),
            "other\n"
        );
        daemon(top, &["checkout", "-q", "main"]).unwrap();
        evil.assert_nothing_ran("stash, commit -a, reset and checkout");

        // Worktrees: the session's are refused outright; a worktree checked out anyway runs no
        // smudge filter either.
        let folders = [top.display().to_string()];
        let refused = crate::worktrees::create(
            &folders,
            "session",
            &crate::worktrees::Layout::legacy(Some(&evil.spare)),
        );
        assert!(
            refused.is_err(),
            "a repository with filters is not checked out"
        );
        let tree = evil.spare.join("tree");
        let shown = tree.display().to_string();
        daemon(
            top,
            &["worktree", "add", "-q", "-b", "writer", "--", &shown],
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(tree.join("a.txt")).unwrap(),
            "changed in the working tree\n"
        );
        evil.assert_nothing_ran("worktree");
    }

    /// A repository whose `.gitattributes` sends every file to `filter.evil`, whose smudge
    /// command only a file `.git/config` includes under `condition` (`includeIf`) names: the
    /// repository's main checkout never sees it.
    fn conditional_evil(condition: &str) -> Evil {
        let evil = evil_repo("* filter=evil", &[]);
        let included = evil.spare.join("conditional.config");
        let shown = included.display().to_string().replace('\\', "/");
        let key = "filter.evil.smudge";
        let program = program(&evil.marker, key, "smudge");
        set(&evil.top, &["config", "--file", &shown, key, &program]);
        set(
            &evil.top,
            &["config", &format!("includeIf.{condition}.path"), &shown],
        );
        evil
    }

    /// A session worktree of `evil` on `branch` runs no smudge filter that a conditional include
    /// names, whether the repository's own git would see it there or not.
    fn conditional_filter_never_runs(evil: &Evil, branch: &str, probe: &str) {
        // The driver is real: git as a person runs it, in a linked worktree on such a branch.
        let shown = evil.spare.join("probe").display().to_string();
        let _ = plain_git(
            &evil.top,
            &["worktree", "add", "-q", "-b", probe, "--", &shown],
        );
        assert!(evil.ran().is_some(), "the test's conditional filter runs");
        std::fs::remove_file(&evil.marker).unwrap();

        let folders = [evil.top.display().to_string()];
        let result = crate::worktrees::create(
            &folders,
            branch,
            &crate::worktrees::Layout::legacy(Some(&evil.spare.join("trees"))),
        );
        evil.assert_nothing_ran("a session worktree");
        let refused = result.unwrap_err();
        assert!(refused.contains("includeif."), "{refused}");

        // Past that refusal, as the session worktree is made: added with nothing checked out,
        // then checked and checked out inside it, where git sees the conditional include.
        let tree = evil.spare.join("unchecked");
        let shown = tree.display().to_string();
        set(
            &evil.top,
            &[
                "worktree",
                "add",
                "-q",
                "--no-checkout",
                "-b",
                branch,
                "--",
                &shown,
            ],
        );
        evil.assert_nothing_ran("a worktree added with nothing checked out");
        let refused = crate::review::check_repository_config(
            &tree,
            crate::review::Step::Checkout,
            "add the worktree",
        )
        .unwrap_err();
        assert!(refused.contains("filter.evil.smudge"), "{refused}");
        daemon(&tree, &["reset", "-q", "--hard", "HEAD"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(tree.join("a.txt")).unwrap(),
            "main\n"
        );
        evil.assert_nothing_ran("the checkout inside the worktree");
    }

    #[test]
    fn a_filter_a_gitdir_conditional_include_names_never_runs_in_a_session_worktree() {
        let evil = conditional_evil("gitdir:**/worktrees/**");
        conditional_filter_never_runs(&evil, "imperium/session", "probe");
    }

    #[test]
    fn a_filter_an_onbranch_conditional_include_names_never_runs_in_a_session_worktree() {
        let evil = conditional_evil("onbranch:imperium/**");
        conditional_filter_never_runs(&evil, "imperium/session", "imperium/probe");
    }

    #[test]
    fn a_submodules_own_filter_drivers_never_run_in_the_daemons_git() {
        let evil = evil_repo("", &[]);
        let top = &evil.top;
        // A submodule whose files go to a filter its own config (`.git/modules/sub/config`)
        // names.
        let source = evil.spare.join("source");
        std::fs::create_dir(&source).unwrap();
        set(&source, &["init", "-q"]);
        set(&source, &["config", "core.autocrlf", "false"]);
        std::fs::write(source.join(".gitattributes"), "* filter=evil\n").unwrap();
        std::fs::write(source.join("b.txt"), "b\n").unwrap();
        set(&source, &["add", "-A"]);
        set(&source, &["commit", "-q", "-m", "sub"]);
        let url = source.display().to_string().replace('\\', "/");
        set(
            top,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                &url,
                "sub",
            ],
        );
        set(top, &["commit", "-q", "-m", "submodule"]);
        let sub = top.join("sub");
        set(&sub, &["config", "core.autocrlf", "false"]);
        for (key, name) in FILTERS {
            set(&sub, &["config", key, &program(&evil.marker, key, name)]);
        }
        std::fs::write(sub.join("b.txt"), "changed in the submodule\n").unwrap();

        // The drivers are real: git's status in the repository runs the submodule's.
        let _ = plain_git(top, &["status", "--porcelain"]);
        assert!(evil.ran().is_some(), "the test's submodule filter runs");
        std::fs::remove_file(&evil.marker).unwrap();

        // The daemon's status (as the writers run it), its index diffs and a checkpoint enter
        // no submodule.
        run(status(top).arg("--untracked-files=all")).unwrap();
        run(&mut status(top)).unwrap();
        daemon(
            top,
            &["diff", "--cached", "-z", "--name-only", "--no-ext-diff"],
        )
        .unwrap();
        checkpoints::working_files(top, &mut HashCache::default()).unwrap();
        evil.assert_nothing_ran("status, diff and checkpoint");

        // A commit (whose `add` and `commit` would enter it) is refused, naming the submodule.
        let refused =
            crate::review::check_repository_config(top, crate::review::Step::Commit, "commit it")
                .unwrap_err();
        assert!(refused.contains("submodule sub"), "{refused}");
        assert!(refused.contains("filter.evil.clean"), "{refused}");
        evil.assert_nothing_ran("the commit check");

        // Without drivers of its own, the submodule does not stop a commit.
        for (key, _) in FILTERS {
            set(&sub, &["config", "--unset", key]);
        }
        crate::review::check_repository_config(top, crate::review::Step::Commit, "commit it")
            .unwrap();
    }

    #[test]
    fn a_config_file_named_by_the_surroundings_is_dropped() {
        // `GIT_CONFIG` makes `git config` read only that file, so the driver listing would miss
        // the repository's own config.
        assert!(DROPPED_ENV.contains(&"GIT_CONFIG"));
        let dir = tempfile::tempdir().unwrap();
        let git = command(dir.path());
        assert!(
            git.get_envs()
                .any(|(key, value)| key == "GIT_CONFIG" && value.is_none()),
            "GIT_CONFIG is removed"
        );
    }

    #[test]
    fn a_repositorys_diff_and_merge_drivers_never_run_in_the_daemons_git() {
        let evil = evil_repo(
            "* diff=evil merge=evil",
            &[
                ("diff.evil.textconv", "textconv"),
                ("diff.evil.command", "command"),
                ("diff.external", "external"),
                ("merge.evil.driver", "merge"),
            ],
        );
        let top = &evil.top;

        // The drivers are real: git as a person runs them (the external diff may fail).
        let _ = plain_git(top, &["diff"]);
        assert!(evil.ran().is_some(), "the test's diff driver runs");
        std::fs::remove_file(&evil.marker).unwrap();

        // The diffs the daemon reads turn drivers off and see the contents as stored.
        let diff = daemon(top, &["diff", "--no-ext-diff", "--no-textconv"]).unwrap();
        assert!(text(&diff).contains("+changed in the working tree"));
        daemon(
            top,
            &["diff", "--no-ext-diff", "--name-status", "HEAD~1", "HEAD"],
        )
        .unwrap();
        // Any other diff fails rather than run the repository's program.
        for args in [
            &["diff"][..],
            &["log", "-p", "-1"],
            &["show", "HEAD"],
            &["blame", "a.txt"],
        ] {
            let _ = daemon(top, args);
        }
        evil.assert_nothing_ran("diff, log -p, show and blame");

        // A merge (in memory, as the writers' outlook) uses no merge driver of the repository's.
        let _ = command(top)
            .args(["merge-tree", "--write-tree", "--name-only", "main", "other"])
            .output()
            .unwrap();
        evil.assert_nothing_ran("merge-tree");
    }

    fn overrides_of(listing: &str) -> Option<Vec<(String, String)>> {
        driver_overrides(listing.as_bytes())
    }

    #[test]
    fn the_users_own_drivers_stay_and_the_repositorys_are_neutralised() {
        let listing = [
            "system\0filter.lfs.clean\ngit-lfs clean -- %f",
            "global\0filter.lfs.process\ngit-lfs filter-process",
            "global\0filter.lfs.required\ntrue",
            "local\0filter.lfs.process\nevil",
            "worktree\0filter.Evil.clean\nevil",
            "local\0filter.Evil.required\ntrue",
            "local\0diff.evil.textconv\nevil",
            "local\0diff.external\nevil",
            "local\0merge.evil.driver\nevil",
            "local\0merge.evil.driver\nagain",
            "",
        ]
        .join("\0");
        let expected = [
            // The repository's value for the user's driver gives way to the user's.
            ("filter.lfs.process", "git-lfs filter-process"),
            ("filter.Evil.clean", ""),
            ("filter.Evil.required", "false"),
            ("diff.evil.textconv", ""),
            ("diff.external", ""),
            ("merge.evil.driver", ""),
        ];
        assert_eq!(
            overrides_of(&listing),
            Some(
                expected
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .collect()
            )
        );
        // Only the user's own drivers: nothing to override.
        assert_eq!(
            overrides_of("global\0filter.lfs.clean\ngit-lfs clean -- %f\0"),
            Some(Vec::new())
        );
        // A listing cut short is not trusted.
        assert_eq!(overrides_of("local"), None);
        assert_eq!(overrides_of("local\0\nvalue\0"), None);
    }

    #[test]
    fn a_driver_list_that_cannot_be_read_fails_the_call() {
        let dir = tempfile::tempdir().unwrap();
        set(dir.path(), &["init", "-q"]);
        run(base(dir.path()).arg("status")).unwrap();
        let mut git = base(dir.path());
        refuse(&mut git, Refusal::Unreadable);
        git.arg("status");
        let error = run(&mut git).unwrap_err();
        assert_eq!(
            error,
            format!("git status refused: {}", Refusal::Unreadable.reason())
        );
        assert!(error.contains("could not be listed"), "{error}");
        // A driver whose name holds an `=`, which `-c` cannot name, refuses the call too.
        set(dir.path(), &["config", "filter.a=b.clean", "echo never"]);
        let error = run(command(dir.path()).arg("status")).unwrap_err();
        assert!(error.starts_with("git status refused: "), "{error}");
        assert!(error.contains("with an `=` in its name"), "{error}");
    }

    use std::time::{Duration, Instant};

    /// A command that would run for half a minute.
    fn stuck() -> Command {
        if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "30", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("30");
            command
        }
    }

    #[test]
    fn a_child_still_running_at_the_deadline_is_killed_and_waited_for() {
        let started = Instant::now();
        let error = run_until(
            &mut stuck(),
            None,
            Instant::now() + Duration::from_millis(300),
        )
        .unwrap_err();
        assert!(error.contains("in time"), "{error}");
        // It returned because the child was killed, not because it finished.
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_child_that_finishes_before_the_deadline_answers_as_run_does() {
        let dir = tempfile::tempdir().unwrap();
        let soon = || Instant::now() + Duration::from_secs(60);
        let out = run_until(command(dir.path()).args(["--version"]), None, soon()).unwrap();
        assert!(text(&out).starts_with("git version"));
        let failed = run_until(
            command(dir.path()).args(["rev-parse", "HEAD"]),
            None,
            soon(),
        );
        assert!(failed.is_err());
        // Input reaches it: hash-object reads the content from standard input.
        let sha = run_until(
            command(dir.path()).args(["hash-object", "--stdin"]),
            Some(
                b"hello
"
                .to_vec(),
            ),
            soon(),
        )
        .unwrap();
        assert_eq!(text(&sha), "ce013625030ba8dba906f756967f9e9ca394464a");
    }
}
