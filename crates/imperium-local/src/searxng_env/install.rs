//! The install itself: source, environment, packages, smoke check and record.

use super::activate::activate;
use super::fetch::{Fetch, GITHUB_API, download_host_ok, sha256_file, sha256_text};
use super::layout::{
    Managed, Serve, launcher_path, read_json, read_managed, src_dir, venv_dir, venv_python,
    version_dir, write_atomic,
};
use super::pins::{LAUNCHER, LOCK, SOURCE, commit12, default_engines, valid_commit};
use super::plan::Plan;
use super::runner::Runner;
use super::smoke::{Smoke, SmokeCheck};
use super::uv::provide_uv;
use crate::runtime::InstallError;
use crate::vllm_env::RunResult;
use std::path::{Path, PathBuf};

/// What an install reports as it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A step begins.
    Step(String),
    /// A line of a command's output (masked).
    Output(String),
}

/// What an install works through.
pub struct Tools<'a> {
    pub runner: &'a dyn Runner,
    pub fetch: &'a dyn Fetch,
    pub smoke: &'a dyn Smoke,
}

/// Runs one command of the install, passing its output on; a failure ends the install.
pub(super) fn run_step(
    tools: &Tools<'_>,
    program: &str,
    args: &[String],
    env: &[(String, String)],
    dir: &Path,
    on_event: &mut dyn FnMut(Event),
) -> Result<(), String> {
    match tools.runner.run(program, args, env, dir, &mut |line| {
        on_event(Event::Output(line.to_string()));
    }) {
        RunResult::Ok => Ok(()),
        RunResult::Missing => Err(format!("{program} is not installed")),
        RunResult::Failed(why) => Err(format!(
            "{program} {}: {why}",
            args.first().map_or("", String::as_str)
        )),
    }
}

pub(super) fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `text` with paths under `data_dir` shown from the data folder on: the folder holds the
/// account name, and the message is asked into a public report.
fn without_data_folder(mut text: String, data_dir: &Path) -> String {
    let mut folders = vec![data_dir.to_string_lossy().into_owned()];
    if let Ok(real) = data_dir.canonicalize() {
        let real = real.to_string_lossy().into_owned();
        // Windows gives `\\?\C:\...`; the same folder is also named without the prefix.
        let plain = real.strip_prefix(r"\\?\").map(str::to_string);
        folders.insert(0, real);
        folders.extend(plain);
    }
    for folder in folders {
        // As written, and as a `{:?}` of the path writes it.
        for said in [folder.clone(), folder.replace('\\', r"\\")] {
            for separator in [r"\\", r"\", "/"] {
                text = text.replace(&format!("{said}{separator}"), "");
            }
            text = text.replace(&said, "the data folder");
        }
    }
    text
}

/// Why unpacking failed, down to the operating system's own words, and what the user can do.
fn unpack_failure(error: &InstallError, data_dir: &Path) -> String {
    use std::error::Error;
    let mut text = error.to_string();
    let mut cause = match error {
        InstallError::Io(_, inner) => inner.source(),
        _ => None,
    };
    while let Some(deeper) = cause {
        let said = deeper.to_string();
        if !text.contains(&said) {
            text = format!("{text}: {said}");
        }
        cause = deeper.source();
    }
    let text = without_data_folder(text, data_dir);
    format!(
        "{text}. Nothing was installed. Try again; if it fails the same way, choose another web \
         search provider in Settings and report this message at \
         github.com/Densetsu152637/Imperium-App/issues"
    )
}

/// Renames, waiting a few seconds while Windows refuses because something, mostly a virus
/// scanner, still holds a file in the folder that was just written.
pub(super) fn rename_patiently(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(error)
                if cfg!(windows)
                    && error.kind() == std::io::ErrorKind::PermissionDenied
                    && tries < 50 =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            done => return done,
        }
    }
}

/// Installs the pinned SearXNG as a new install, smoke-tests it, records it, and switches to it,
/// keeping the one used before for rollback. Nothing outside the new install's own folder
/// changes until the smoke test passes, and a failure removes that folder, so a failed or
/// interrupted install leaves nothing behind that looks installed. `env` is the allowlisted
/// environment ([`install_env`]). Blocks: call it from a thread that may.
pub fn install(
    data_dir: &Path,
    plan: &Plan,
    env: &[(String, String)],
    tools: &Tools<'_>,
    on_event: &mut dyn FnMut(Event),
) -> Result<Managed, String> {
    if !valid_commit(&plan.commit) {
        return Err("the plan does not name a SearXNG commit".into());
    }
    if let Some(existing) = read_managed(data_dir, &plan.commit) {
        on_event(Event::Step("Already installed".into()));
        activate(data_dir, &plan.commit).map_err(|error| error.to_string())?;
        return Ok(existing);
    }
    let uv = text(&provide_uv(data_dir, plan, tools, on_event)?);
    let dir = version_dir(data_dir, &plan.commit);
    // The leftovers of an earlier attempt that never finished.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let built = build(data_dir, plan, env, tools, on_event, &uv);
    match built {
        Ok(record) => {
            activate(data_dir, &record.commit).map_err(|error| error.to_string())?;
            Ok(record)
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(error)
        }
    }
}

/// What one build works with: where it installs, what it installs, and with which tools.
struct Build<'a> {
    data_dir: &'a Path,
    plan: &'a Plan,
    env: &'a [(String, String)],
    tools: &'a Tools<'a>,
    uv: &'a str,
    dir: PathBuf,
}

impl Build<'_> {
    /// The source: GitHub's archive of exactly the pinned commit, unpacked only if its digest is
    /// the pinned one, under the shared extraction rules.
    fn fetch_source(&self, on_event: &mut dyn FnMut(Event)) -> Result<(), String> {
        let (dir, plan) = (&self.dir, self.plan);
        on_event(Event::Step(format!(
            "Downloading the SearXNG source at {} ({SOURCE})",
            commit12(&plan.commit)
        )));
        let url = format!("{GITHUB_API}/repos/searxng/searxng/tarball/{}", plan.commit);
        if !download_host_ok(&url) {
            return Err("the source address is not a GitHub address".into());
        }
        let archive = dir.join("searxng-source.tar.gz");
        // The tarball route of the API answers 415 to `application/octet-stream`.
        self.tools
            .fetch
            .get(&url, "application/vnd.github+json", &archive)?;
        let actual = sha256_file(&archive).map_err(|error| error.to_string())?;
        if actual != plan.archive_sha256 {
            return Err(format!(
                "the SearXNG archive has the digest {actual}, not the pinned {}; nothing was installed",
                plan.archive_sha256
            ));
        }
        let unpacked = dir.join("unpacked");
        let skipped = crate::runtime::extract_source(&archive, &unpacked)
            .map_err(|error| unpack_failure(&error, self.data_dir))?;
        if skipped.unsafe_names > 0 {
            on_event(Event::Step(format!(
                "Skipped {} archive entries whose names Windows reads as devices or streams",
                skipped.unsafe_names
            )));
        }
        if skipped.links > 0 {
            on_event(Event::Step(format!(
                "Left out {} links of the archive with nothing behind them",
                skipped.links
            )));
        }
        let _ = std::fs::remove_file(&archive);
        let mut tops = std::fs::read_dir(&unpacked)
            .map_err(|error| error.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        let top = match (tops.pop(), tops.is_empty()) {
            (Some(top), true) if top.join("requirements.txt").is_file() => top,
            _ => return Err("the SearXNG archive is not a source tree".into()),
        };
        let src = src_dir(self.data_dir, &plan.commit);
        rename_patiently(&top, &src).map_err(|error| format!("{}: {error}", src.display()))?;
        let _ = std::fs::remove_dir_all(&unpacked);
        Ok(())
    }

    /// Imperium's own launcher and the lock, from this binary; returns the lock's path.
    fn write_embedded(&self) -> Result<PathBuf, String> {
        let launcher = launcher_path(self.data_dir, &self.plan.commit);
        write_atomic(&launcher, LAUNCHER)
            .map_err(|error| format!("{}: {error}", launcher.display()))?;
        let lock = self.dir.join("requirements.lock");
        write_atomic(&lock, LOCK).map_err(|error| format!("{}: {error}", lock.display()))?;
        Ok(lock)
    }

    /// One `uv` command of the install, run in the install's folder.
    fn uv_step(&self, args: &[String], on_event: &mut dyn FnMut(Event)) -> Result<(), String> {
        run_step(self.tools, self.uv, args, self.env, &self.dir, on_event)
    }

    /// Python and the packages: hashes required, wheels only, no build script of a dependency.
    fn install_packages(&self, lock: &Path, on_event: &mut dyn FnMut(Event)) -> Result<(), String> {
        let (data_dir, plan) = (self.data_dir, self.plan);
        let venv = venv_dir(data_dir, &plan.commit);
        let python = text(&venv_python(&venv));
        on_event(Event::Step(format!(
            "Creating Python {} environment",
            plan.python
        )));
        let venv_text = text(&venv);
        let venv_args = [
            "--no-config",
            "venv",
            "--managed-python",
            "--python",
            plan.python.as_str(),
            venv_text.as_str(),
        ]
        .map(str::to_string);
        self.uv_step(&venv_args, on_event)?;
        on_event(Event::Step("Installing the locked packages".into()));
        let lock_text = text(lock);
        let sync = [
            "--no-config",
            "pip",
            "sync",
            "--python",
            python.as_str(),
            "--require-hashes",
            "--only-binary",
            ":all:",
            lock_text.as_str(),
        ]
        .map(str::to_string);
        self.uv_step(&sync, on_event)?;
        on_event(Event::Step("Installing SearXNG".into()));
        let src_text = text(&src_dir(data_dir, &plan.commit));
        let install = [
            "--no-config",
            "pip",
            "install",
            "--python",
            python.as_str(),
            "--no-deps",
            "--no-build-isolation",
            src_text.as_str(),
        ]
        .map(str::to_string);
        self.uv_step(&install, on_event)
    }

    /// Starts it under each server in turn, and keeps the first that works.
    fn first_serving(&self, on_event: &mut dyn FnMut(Event)) -> Result<Serve, String> {
        let engines = default_engines();
        let mut failures = Vec::new();
        for candidate in [Serve::Granian, Serve::Waitress] {
            on_event(Event::Step(format!(
                "Checking that it starts under {}",
                candidate.name()
            )));
            let check = SmokeCheck {
                data_dir: self.data_dir.to_path_buf(),
                commit: self.plan.commit.clone(),
                serve: candidate,
                engines: engines.clone(),
                env: self.env.to_vec(),
            };
            match self.tools.smoke.run(&check) {
                Ok(()) => return Ok(candidate),
                Err(why) => failures.push(format!("{}: {why}", candidate.name())),
            }
        }
        Err(format!(
            "SearXNG does not start on this machine ({}); nothing was installed",
            failures.join("; ")
        ))
    }

    /// Written last: no record, no install.
    fn record(&self, serve: Serve) -> Result<Managed, String> {
        let plan = self.plan;
        let record = Managed {
            mode: "native".into(),
            commit: plan.commit.clone(),
            python: plan.python.clone(),
            serve,
            archive_sha256: plan.archive_sha256.clone(),
            launcher_sha256: sha256_text(LAUNCHER),
            lock_sha256: sha256_text(LOCK),
            uv_version: plan.uv_version.clone(),
            uv_source: "downloaded".to_string(),
        };
        let json = serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?;
        write_atomic(&self.dir.join("managed.json"), json).map_err(|error| error.to_string())?;
        Ok(record)
    }
}

pub(super) fn build(
    data_dir: &Path,
    plan: &Plan,
    env: &[(String, String)],
    tools: &Tools<'_>,
    on_event: &mut dyn FnMut(Event),
    uv: &str,
) -> Result<Managed, String> {
    let build = Build {
        data_dir,
        plan,
        env,
        tools,
        uv,
        dir: version_dir(data_dir, &plan.commit),
    };
    build.fetch_source(on_event)?;
    let lock = build.write_embedded()?;
    build.install_packages(&lock, on_event)?;
    let serve = build.first_serving(on_event)?;
    build.record(serve)
}

/// Rewrites the install's launcher from the one embedded in the running binary when it differs
/// (an Imperium update changed it, or the file was altered), so what runs is always Imperium's
/// own current code. Needs no download and no consent. Returns whether it rewrote.
pub fn refresh_launcher(data_dir: &Path, commit: &str) -> std::io::Result<bool> {
    let path = launcher_path(data_dir, commit);
    if std::fs::read_to_string(&path).is_ok_and(|current| current == LAUNCHER) {
        return Ok(false);
    }
    write_atomic(&path, LAUNCHER)?;
    if let Some(mut record) =
        read_json::<Managed>(&version_dir(data_dir, commit).join("managed.json"))
    {
        record.launcher_sha256 = sha256_text(LAUNCHER);
        let json = serde_json::to_string_pretty(&record).map_err(std::io::Error::other)?;
        write_atomic(&version_dir(data_dir, commit).join("managed.json"), json)?;
    }
    Ok(true)
}
