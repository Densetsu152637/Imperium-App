//! Swaps the shipped files of a CLI archive install, all or none, and keeps the replaced ones
//! for a rollback. A file that is running is renamed aside, which every platform allows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, anyhow, bail};
use semver::Version;

use super::daemon::Daemon;

const BINARIES: [&str; 3] = ["imperium", "imperium-core", "imperium-script"];
const FOLDERS: [&str; 2] = ["policy", "pets"];
/// The new files, unpacked on the install's own filesystem.
const STAGE: &str = ".imperium-update";
/// The files the last update replaced.
const PREVIOUS: &str = ".imperium-previous";
const VERSION_FILE: &str = "VERSION";

fn binary(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn items() -> impl Iterator<Item = String> {
    BINARIES
        .iter()
        .map(|name| binary(name))
        .chain(FOLDERS.iter().map(|name| (*name).to_string()))
}

/// Refuses an install that something else maintains, naming how to update it.
pub(super) fn refuse_managed(dir: &Path) -> anyhow::Result<()> {
    let bundled = dir
        .components()
        .any(|c| c.as_os_str().to_string_lossy().ends_with(".app"))
        || dir.to_string_lossy().contains("/.mount_")
        || dir.join(binary("imperium-desktop")).exists();
    if bundled {
        bail!("this imperium belongs to the desktop app: update it from the app");
    }
    if ["/usr/bin", "/usr/sbin", "/usr/lib", "/usr/lib64"]
        .iter()
        .any(|system| dir.starts_with(system))
    {
        bail!("this imperium was installed from a package: update it with apt or dnf");
    }
    if BINARIES
        .iter()
        .any(|name| !dir.join(binary(name)).is_file())
        || FOLDERS.iter().any(|name| !dir.join(name).is_dir())
    {
        bail!("this folder is not a CLI archive install: download the new archive instead");
    }
    Ok(())
}

/// A folder for the new files, removed when dropped.
pub(super) struct Stage(PathBuf);

impl Stage {
    pub(super) fn create(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join(STAGE);
        if path.exists() {
            fs::remove_dir_all(&path).context("could not clear an earlier update's files")?;
        }
        fs::create_dir(&path).with_context(|| format!("could not write to {}", dir.display()))?;
        Ok(Self(path))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What the binary at `path` answers to `--version`.
pub(super) fn run_version(path: &Path) -> anyhow::Result<String> {
    let output = Command::new(path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("could not run {}", path.display()))?;
    if !output.status.success() {
        bail!("{} --version failed", path.display());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Every new binary must report the manifest's version: the signature does not cover it.
pub(super) fn check_versions(
    dir: &Path,
    version: &Version,
    run: &dyn Fn(&Path) -> anyhow::Result<String>,
) -> anyhow::Result<()> {
    for name in BINARIES {
        let found = super::parse_version(&run(&dir.join(binary(name)))?)?;
        if &found != version {
            bail!("{name} in the download is version {found}, not {version}; nothing is installed");
        }
    }
    if let Some(missing) = FOLDERS.iter().find(|name| !dir.join(name).is_dir()) {
        bail!("the download has no {missing} folder; nothing is installed");
    }
    Ok(())
}

/// Moves each item of `from` into `dir`, and the item it replaces into `aside`. On any failure
/// every move made is undone.
fn swap(dir: &Path, from: &Path, aside: &Path) -> anyhow::Result<()> {
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut step = |source: PathBuf, to: PathBuf| -> anyhow::Result<()> {
        fs::rename(&source, &to)
            .with_context(|| format!("could not move {} to {}", source.display(), to.display()))?;
        moved.push((source, to));
        Ok(())
    };
    let result = items().try_for_each(|item| {
        let current = dir.join(&item);
        if current.exists() {
            step(current.clone(), aside.join(&item))?;
        }
        step(from.join(&item), current)
    });
    if result.is_err() {
        for (source, to) in moved.iter().rev() {
            let _ = fs::rename(to, source);
        }
    }
    result
}

/// An empty folder named [`PREVIOUS`]. An older one that cannot be deleted (a program in it
/// still runs) is renamed out of the way.
fn fresh_previous(dir: &Path) -> anyhow::Result<PathBuf> {
    let path = dir.join(PREVIOUS);
    if path.exists() && fs::remove_dir_all(&path).is_err() {
        let aside = dir.join(format!("{PREVIOUS}-{}", std::process::id()));
        fs::rename(&path, aside).context("could not set the older backup aside")?;
    }
    fs::create_dir(&path)?;
    Ok(path)
}

/// Swaps `from` in around a daemon restart. `old` is the version being replaced, kept beside the
/// backup. A new daemon that does not come up brings the previous files and daemon back.
pub(super) fn apply(
    dir: &Path,
    from: &Path,
    old: &Version,
    daemon: &mut impl Daemon,
    going_back: bool,
) -> anyhow::Result<()> {
    // Before the backup is touched: a daemon that will not stop leaves it as it was.
    let was_running = daemon.running();
    if was_running {
        let handed = daemon
            .handoff()
            .context("the daemon could not write its handoff snapshot; nothing is changed");
        // A daemon too broken to hand off is the one being gone back from.
        if !going_back {
            handed?;
        }
        daemon.stop()?;
    }
    let previous = fresh_previous(dir).and_then(|previous| {
        fs::write(previous.join(VERSION_FILE), old.to_string())?;
        Ok(previous)
    });
    let previous = match previous {
        Ok(previous) => previous,
        Err(error) => {
            if was_running {
                daemon.start(dir)?;
            }
            return Err(error.context("nothing is changed"));
        }
    };
    if let Err(error) = swap(dir, from, &previous) {
        if was_running {
            daemon.start(dir)?;
        }
    };
    match daemon.start(dir) {
        Ok(()) => {
            if !was_running {
                daemon.stop()?;
            }
            Ok(())
        }
        Err(cause) => {
            // The new files go back where they came from, which the swap left empty.
            swap(dir, &previous, from).with_context(|| {
                format!(
                    "the new daemon failed ({cause:#}) and the previous files, in {}, could not \
                     be put back",
                    previous.display()
                )
            })?;
            // Handed back to the caller, which may hold the only copy of them.
            for item in items() {
                let _ = fs::rename(failed.path().join(&item), from.join(&item));
            }
            if was_running {
                daemon
                    .start(dir)
                    .context("the previous files are back, but the old daemon did not start")?;
            }
            Err(anyhow!(
                "the new daemon failed its health check: {cause:#}. The previous version is \
                 restored"
            ))
        }
    }
}

/// Goes back to the files the last update replaced; returns their version.
pub(super) fn rollback(dir: &Path, daemon: &mut impl Daemon) -> anyhow::Result<String> {
    let previous = dir.join(PREVIOUS);
    let version = fs::read_to_string(previous.join(VERSION_FILE))
        .context("there is no earlier version to go back to")?;
    if BINARIES
        .iter()
        .any(|name| !previous.join(binary(name)).is_file())
    {
        bail!("there is no earlier version to go back to");
    }
    let stage = Stage::create(dir)?;
    let current = super::parse_version(crate::cli::BUILD_VERSION)?;
    let done = items()
        .try_for_each(|item| fs::rename(previous.join(&item), stage.path().join(&item)))
        .map_err(anyhow::Error::from)
        .and_then(|()| apply(dir, stage.path(), &current, daemon, true));
    if let Err(error) = done {
        // The staged files may be the only copy of the earlier version: back where they were.
        let mut kept = fs::create_dir_all(&previous)
            .and_then(|()| fs::write(previous.join(VERSION_FILE), &version));
        for item in items() {
            let staged = stage.path().join(&item);
            if staged.exists() {
                kept = kept.and(fs::rename(staged, previous.join(&item)));
            }
        }
        if kept.is_err() {
            let at = stage.path().display().to_string();
            std::mem::forget(stage);
            return Err(error.context(format!("the earlier version is left in {at}")));
        }
        return Err(error);
    }
    Ok(version.trim().to_string())
}

/// Returns what `stage` holds of the earlier version to its backup `previous`.
fn restore(previous: &Path, stage: &Path, version: &str) -> anyhow::Result<()> {
    let staged: Vec<_> = items()
        .filter(|item| stage.join(item).exists() && !previous.join(item).exists())
        .collect();
    if staged.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(previous)?;
    for item in &staged {
        fs::rename(stage.join(item), previous.join(item))?;
    }
    fs::write(previous.join(VERSION_FILE), version)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A daemon that only records, and refuses to start a `broken` build.
    #[derive(Default)]
    struct Fake {
        running: bool,
        calls: Vec<String>,
        no_handoff: bool,
    }

    impl Daemon for Fake {
        fn running(&mut self) -> bool {
            self.running
        }
        fn handoff(&mut self) -> anyhow::Result<()> {
            self.calls.push("handoff".into());
            if self.no_handoff {
                bail!("the disk is full");
            }
            Ok(())
        }
        fn stop(&mut self) -> anyhow::Result<()> {
            self.calls.push("stop".into());
            Ok(())
        }
        fn start(&mut self, dir: &Path) -> anyhow::Result<()> {
            let build = fs::read_to_string(dir.join(binary("imperium-core")))?;
            self.calls.push(format!("start {build}"));
            if build == "broken" {
                bail!("no answer");
            }
            Ok(())
        }
    }

    fn put(dir: &Path, text: &str) {
        for name in BINARIES {
            fs::write(dir.join(binary(name)), text).unwrap();
        }
        for name in FOLDERS {
            fs::create_dir_all(dir.join(name)).unwrap();
            fs::write(dir.join(name).join("f"), text).unwrap();
        }
    }

    fn all(dir: &Path, text: &str) -> bool {
        BINARIES
            .iter()
            .all(|name| fs::read_to_string(dir.join(binary(name))).unwrap() == text)
            && FOLDERS
                .iter()
                .all(|name| fs::read_to_string(dir.join(name).join("f")).unwrap() == text)
    }

    fn read(path: &Path) -> anyhow::Result<String> {
        Ok(fs::read_to_string(path)?)
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn every_shipped_file_is_replaced_and_reports_one_version() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "1.0.0");
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "1.1.0");
        check_versions(stage.path(), &version("1.1.0"), &read).unwrap();
        assert!(check_versions(stage.path(), &version("1.2.0"), &read).is_err());
        let mut daemon = Fake {
            running: true,
            ..Fake::default()
        };
        apply(
            dir.path(),
            stage.path(),
            &version("1.0.0"),
            &mut daemon,
            false,
        )
        .unwrap();
        assert!(all(dir.path(), "1.1.0"));
        assert_eq!(daemon.calls, ["handoff", "stop", "start 1.1.0"]);
        assert_eq!(rollback(dir.path(), &mut daemon).unwrap(), "1.0.0");
        assert!(all(dir.path(), "1.0.0"));
    }

    #[test]
    fn a_broken_new_daemon_is_rolled_back_and_the_old_one_restarted() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "old");
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "broken");
        let mut daemon = Fake {
            running: true,
            ..Fake::default()
        };
        let error = apply(
            dir.path(),
            stage.path(),
            &version("1.0.0"),
            &mut daemon,
            false,
        )
        .unwrap_err();
        assert!(error.to_string().contains("no answer"), "{error}");
        assert!(all(dir.path(), "old"));
        assert_eq!(daemon.calls.last().unwrap(), "start old");
    }

    #[test]
    fn a_rollback_that_fails_keeps_the_earlier_version() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "broken");
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "new");
        let mut daemon = Fake::default();
        apply(
            dir.path(),
            stage.path(),
            &version("1.0.0"),
            &mut daemon,
            false,
        )
        .unwrap();
        drop(stage);
        daemon.running = true;
        assert!(rollback(dir.path(), &mut daemon).is_err());
        assert!(all(dir.path(), "new"));
        assert!(all(&dir.path().join(PREVIOUS), "broken"));
    }

    #[test]
    fn a_swap_that_fails_midway_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "old");
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "new");
        fs::remove_dir_all(stage.path().join("pets")).unwrap();
        let mut daemon = Fake::default();
        assert!(
            apply(
                dir.path(),
                stage.path(),
                &version("1.0.0"),
                &mut daemon,
                false
            )
            .is_err()
        );
        assert!(all(dir.path(), "old"));
    }

    #[test]
    fn a_desktop_or_incomplete_install_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(refuse_managed(dir.path()).is_err());
        put(dir.path(), "x");
        refuse_managed(dir.path()).unwrap();
        fs::write(dir.path().join(binary("imperium-desktop")), "").unwrap();
        assert!(refuse_managed(dir.path()).is_err());
        assert!(refuse_managed(Path::new("/usr/bin")).is_err());
    }

    #[test]
    fn a_rollback_that_fails_keeps_the_earlier_version() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "1.0.0");
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "1.1.0");
        let mut daemon = Fake {
            running: true,
            ..Fake::default()
        };
        apply(dir.path(), stage.path(), &version("1.0.0"), &mut daemon).unwrap();
        drop(stage);
        daemon.no_handoff = true;
        assert!(rollback(dir.path(), &mut daemon).is_err());
        assert!(all(dir.path(), "1.1.0"));
        daemon.no_handoff = false;
        assert_eq!(rollback(dir.path(), &mut daemon).unwrap(), "1.0.0");
        assert!(all(dir.path(), "1.0.0"));
    }
}
