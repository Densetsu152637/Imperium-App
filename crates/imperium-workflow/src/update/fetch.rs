//! Fetching a pack's source with `git`. The command line (`imperium pack check`) and the daemon
//! (`packs.check`) both fetch here, and only when the user asks. It blocks: run it off an async
//! runtime.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{MAX_FILE_BYTES, MAX_FILES, PackStore, Snapshot, Source, UpdateError};

/// Longest one git command of a fetch may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(300);

/// Removes its folder when dropped.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Clones the source and reads its files and the commit it was at. Nothing from the clone runs:
/// hooks are off, the `ext::` transport is refused, there are no prompts, LFS downloads or
/// submodules, and `.git` and anything that is not a regular file is left out of the pack. The
/// clone is made without a checkout and without files over the size limit; the file count and
/// any omitted file are checked before a single file is written to disk.
pub fn fetch(store: &PackStore, source: &Source) -> Result<(Snapshot, String), UpdateError> {
    static FETCHES: AtomicU64 = AtomicU64::new(0);
    let scratch = store.scratch();
    std::fs::create_dir_all(&scratch).map_err(|error| {
        UpdateError::Invalid(format!("could not create {}: {error}", scratch.display()))
    })?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    // The counter keeps two fetches of one process apart even when the clock does not.
    let number = FETCHES.fetch_add(1, Ordering::Relaxed);
    let work = scratch.join(format!("{}-{unique}-{number}", std::process::id()));
    let _cleanup = Cleanup(work.clone());
    let repo = work.join("repo");
    let hooks = work.join("no-hooks");
    let repo_text = repo.display().to_string();
    let limit = format!("--filter=blob:limit={MAX_FILE_BYTES}");
    let mut args: Vec<&str> = vec![
        "clone",
        "--quiet",
        "--no-recurse-submodules",
        "--no-checkout",
        "--depth",
        "1",
        limit.as_str(),
    ];
    if let Some(revision) = &source.revision {
        args.extend(["--branch", revision.as_str()]);
    }
    args.extend(["--", source.url.as_str(), repo_text.as_str()]);
    git(&args, None, &hooks)?;
    let listing = git(&["ls-tree", "-r", "HEAD"], Some(&repo), &hooks)?;
    if listing.lines().count() > MAX_FILES {
        return Err(UpdateError::Invalid(format!(
            "the source has more than {MAX_FILES} files"
        )));
    }
    let objects = git(
        &["rev-list", "--objects", "--missing=print", "HEAD"],
        Some(&repo),
        &hooks,
    )?;
    if objects.lines().any(|line| line.starts_with('?')) {
        return Err(UpdateError::Invalid(format!(
            "the source has a file over {} MiB, which a pack may not",
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    git(&["reset", "--hard", "--quiet", "HEAD"], Some(&repo), &hooks)?;
    let commit = git(&["rev-parse", "HEAD"], Some(&repo), &hooks)?;
    let snapshot = Snapshot::read(&repo)?;
    Ok((snapshot, commit.trim().to_string()))
}

/// One git command of a fetch, with every guard set; `vars` are the caller's environment names.
pub(super) fn git_command(
    args: &[&str],
    dir: Option<&Path>,
    hooks: &Path,
    vars: impl IntoIterator<Item = std::ffi::OsString>,
) -> Command {
    let mut command = Command::new("git");
    // Nothing of the caller's git environment (a GIT_DIR, GIT_CONFIG_*, an askpass helper)
    // steers a fetch of a pack.
    for name in vars {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        // The certificate settings are kept so a fetch from a server behind a private CA works.
        if upper.starts_with("GIT_")
            && !matches!(upper.as_str(), "GIT_SSL_CAINFO" | "GIT_SSL_CAPATH")
        {
            command.env_remove(&name);
        }
    }
    command
        .args(["-c", "protocol.ext.allow=never"])
        .args(["-c", "core.symlinks=false"])
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", &format!("core.hooksPath={}", hooks.display())])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    command
}

fn git(args: &[&str], dir: Option<&Path>, hooks: &Path) -> Result<String, UpdateError> {
    let failed = |why: String| UpdateError::Invalid(why);
    let vars = std::env::vars_os().map(|(name, _)| name);
    let mut child = git_command(args, dir, hooks, vars)
        .spawn()
        .map_err(|error| {
            failed(format!(
                "could not run git; it must be installed to fetch packs: {error}"
            ))
        })?;
    // Both pipes are drained as the process runs, so a chatty git cannot fill one and stall.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + GIT_TIMEOUT;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| failed(format!("could not wait for git: {error}")))?
        {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed("git took longer than 5 minutes".into()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    if !status.success() {
        return Err(failed(format!("git {} failed: {}", args[0], stderr.trim())));
    }
    Ok(stdout)
}
