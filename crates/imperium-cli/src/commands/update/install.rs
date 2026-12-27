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
/// Where a failed rollback leaves the only copy of the earlier version. No run removes it.
const KEPT: &str = ".imperium-kept";
/// Marks a [`STAGE`] that holds that copy because it could not be renamed to [`KEPT`].
const KEEP_MARK: &str = "KEEP";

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
        if path.join(KEEP_MARK).exists() {
            bail!(
                "{} holds the only copy of an earlier version: move it elsewhere first",
                path.display()
            );
        }
        if path.exists() {
            fs::remove_dir_all(&path).context("could not clear an earlier update's files")?;
        }
        fs::create_dir(&path).with_context(|| format!("could not write to {}", dir.display()))?;
        Ok(Self(path))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    /// Leaves the folder on disk, under a name no later run clears; returns where it is.
    fn keep(self, dir: &Path) -> PathBuf {
        let kept = dir.join(format!("{KEPT}-{}", std::process::id()));
        let path = match fs::rename(&self.0, &kept) {
            Ok(()) => kept,
            Err(_) => {
                let _ = fs::write(self.0.join(KEEP_MARK), "");
                self.0.clone()
            }
        };
        std::mem::forget(self);
        path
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

/// The backup an update replaces, kept aside until the new version is in place: dropping it
/// before [`Older::discard`] puts it back as [`PREVIOUS`].
struct Older {
    path: PathBuf,
    aside: Option<PathBuf>,
    keep: bool,
}

impl Older {
    /// Sets an existing [`PREVIOUS`] aside and makes an empty one.
    fn set_aside(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join(PREVIOUS);
        let mut aside = None;
        if path.exists() {
            let to = dir.join(format!("{PREVIOUS}-{}", std::process::id()));
            // Left behind by an earlier run of this process id whose program was still in use.
            if to.exists() {
                fs::remove_dir_all(&to).context("could not clear an older backup")?;
            }
            fs::rename(&path, &to).context("could not set the older backup aside")?;
            aside = Some(to);
        }
        let older = Self {
            path,
            aside,
            keep: false,
        };
        fs::create_dir(&older.path)?;
        Ok(older)
    }

    /// The new backup is complete, so the older one is not needed. One that cannot be deleted
    /// (a program in it still runs) stays.
    fn discard(mut self) {
        self.keep = true;
        if let Some(aside) = &self.aside {
            let _ = fs::remove_dir_all(aside);
        }
    }
}

impl Drop for Older {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        // The new folder holds only the version file once its items are back in place; one that
        // still holds a program or folder is left as it is, with the older backup beside it.
        if items().any(|item| self.path.join(item).exists()) {
            return;
        }
        let _ = fs::remove_dir_all(&self.path);
        if let Some(aside) = &self.aside {
            let _ = fs::rename(aside, &self.path);
        }
    }
}

/// Swaps `from` in around a daemon restart. `old` is the version being replaced, kept beside the
/// backup. A new daemon that does not come up brings the previous files and daemon back, and the
/// files of `from` return to it. Any failure leaves the earlier backup as it was.
pub(super) fn apply(
    dir: &Path,
    from: &Path,
    old: &Version,
    daemon: &mut impl Daemon,
    going_back: bool,
) -> anyhow::Result<()> {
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
    let previous = dir.join(PREVIOUS);
    let swapped = Older::set_aside(dir).and_then(|older| {
        fs::write(previous.join(VERSION_FILE), old.to_string())?;
        swap(dir, from, &previous)?;
        Ok(older)
    });
    let older = match swapped {
        Ok(older) => older,
        Err(error) => {
            if was_running {
                daemon.start(dir)?;
            }
            return Err(error.context("nothing is changed"));
        }
    };
    match daemon.start(dir) {
        Ok(()) => {
            older.discard();
            if !was_running {
                daemon.stop()?;
            }
            Ok(())
        }
        Err(cause) => {
            swap(dir, &previous, from).with_context(|| {
                format!(
                    "the new daemon failed ({cause:#}) and the previous files, in {}, could not \
                     be put back",
                    previous.display()
                )
            })?;
            drop(older);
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

/// Goes back to the files the last update replaced; returns their version. A rollback that
/// fails leaves them where they were, to be tried again.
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
    let current = super::parse_version(crate::cli::BUILD_VERSION)?;
    let stage = Stage::create(dir)?;
    let result = items()
        .try_for_each(|item| {
            fs::rename(previous.join(&item), stage.path().join(&item))
                .with_context(|| format!("could not take {item} out of the backup"))
        })
        .and_then(|()| apply(dir, stage.path(), &current, daemon, true));
    if let Err(error) = result {
        for item in items() {
            let held = stage.path().join(&item);
            if held.exists()
                && let Err(back) = fs::rename(&held, previous.join(&item))
            {
                // The only copy: it must outlive this run and the next.
                let held = stage.keep(dir).display().to_string();
                return Err(error.context(format!(
                    "the earlier version could not be put back ({back}); it is kept in {held}"
                )));
            }
        }
        return Err(error);
    }
    Ok(version.trim().to_string())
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
        /// Made a folder that is not empty when the old build starts again: nothing can be
        /// renamed onto it.
        block: Option<PathBuf>,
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
            if let Some(block) = &self.block {
                fs::create_dir_all(block.join("in-use"))?;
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
    fn a_copy_that_cannot_be_put_back_outlives_the_next_update() {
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
        daemon.block = Some(dir.path().join(PREVIOUS).join(binary("imperium")));
        let error = rollback(dir.path(), &mut daemon).unwrap_err();
        let kept = dir.path().join(format!("{KEPT}-{}", std::process::id()));
        assert!(
            format!("{error:#}").contains(&kept.display().to_string()),
            "{error:#}"
        );
        drop(Stage::create(dir.path()).unwrap());
        assert!(all(&kept, "broken"));
    }

    #[test]
    fn a_marked_stage_is_never_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let stage = dir.path().join(STAGE);
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join(KEEP_MARK), "").unwrap();
        assert!(Stage::create(dir.path()).is_err());
        assert!(stage.join(KEEP_MARK).exists());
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
    fn a_daemon_that_cannot_hand_off_can_still_be_gone_back_from() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "1.0.0");
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "1.1.0");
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
        drop(stage);
        daemon.no_handoff = true;
        assert_eq!(rollback(dir.path(), &mut daemon).unwrap(), "1.0.0");
        assert!(all(dir.path(), "1.0.0"));
    }

    #[test]
    fn a_failed_update_or_rollback_keeps_the_earlier_version() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), "1.0.0");
        let mut daemon = Fake {
            running: true,
            ..Fake::default()
        };
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "1.1.0");
        apply(
            dir.path(),
            stage.path(),
            &version("1.0.0"),
            &mut daemon,
            false,
        )
        .unwrap();
        let kept = dir.path().join(PREVIOUS);
        daemon.no_handoff = true;
        let stage = Stage::create(dir.path()).unwrap();
        put(stage.path(), "1.2.0");
        assert!(
            apply(
                dir.path(),
                stage.path(),
                &version("1.1.0"),
                &mut daemon,
                false
            )
            .is_err()
        );
        assert!(all(&kept, "1.0.0"));
        daemon.no_handoff = false;
        put(stage.path(), "broken");
        assert!(
            apply(
                dir.path(),
                stage.path(),
                &version("1.1.0"),
                &mut daemon,
                false
            )
            .is_err()
        );
        assert!(all(&kept, "1.0.0") && all(dir.path(), "1.1.0"));
        drop(stage);
        assert_eq!(rollback(dir.path(), &mut daemon).unwrap(), "1.0.0");
        assert!(all(dir.path(), "1.0.0"));
    }
}
