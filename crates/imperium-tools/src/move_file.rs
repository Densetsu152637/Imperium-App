//! `move_file`: move or rename a file or folder. Links are moved as links, never followed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::file_locks::{self, hooks};
use crate::{ToolError, Workspace, remote_files};

/// A folder with more entries than this is not moved: each is checked against the rules.
pub const MAX_MOVE_ENTRIES: usize = 20_000;

fn too_many(path: &str) -> ToolError {
    ToolError::Invalid(format!(
        "{path}: holds more than {MAX_MOVE_ENTRIES} entries, too many to check; not moved"
    ))
}

/// The place `path` names, with every folder on the way resolved and the last part left as it
/// is, so a link there is the thing moved and not what it points to.
fn resolve_entry(workspace: &Workspace, path: &str) -> Result<PathBuf, ToolError> {
    let written = Path::new(path.trim());
    let Some(name) = written.file_name() else {
        return Err(ToolError::Invalid(format!(
            "{path}: name a file or a folder, not `.` or `..`"
        )));
    };
    let parent = written
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(|| ".".to_string(), |p| p.to_string_lossy().into_owned());
    let full = workspace.resolve_writable(&parent)?.join(name);
    let is_link = fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink());
    if is_link {
        let text = full.to_string_lossy().replace('\\', "/");
        if imperium_policy::permissions::refused_write(&text)
            || imperium_policy::permissions::refused_access(&text)
        {
            return Err(ToolError::Invalid(format!(
                "{path}: is protected; not moved"
            )));
        }
    } else {
        // Every check a write of this very name makes (read-only grants, refused folders).
        workspace.resolve_writable(path)?;
    }
    Ok(full)
}

fn folded(path: &Path) -> String {
    file_locks::key_of_place(path).as_str().to_string()
}

/// The paths under the folder `source`, relative to it with `/` separators; `None` when it is
/// not a folder (a file, or a link). The caller judges each against the permission rules.
pub async fn move_entries(
    workspace: &Workspace,
    source: &str,
) -> Result<Option<Vec<String>>, ToolError> {
    if workspace.runtime().is_some() {
        return remote_files::entries(workspace, source, MAX_MOVE_ENTRIES).await;
    }
    let full = resolve_entry(workspace, source)?;
    let io_error = |error: io::Error| ToolError::Io(format!("{source}: {error}"));
    if !fs::symlink_metadata(&full).map_err(io_error)?.is_dir() {
        return Ok(None);
    }
    let mut found = Vec::new();
    let mut folders = vec![full.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let path = entry.path();
            // `file_type` of an entry does not follow a link.
            if entry.file_type().map_err(io_error)?.is_dir() {
                folders.push(path.clone());
            }
            let Ok(rest) = path.strip_prefix(&full) else {
                continue;
            };
            found.push(rest.to_string_lossy().replace('\\', "/"));
            if found.len() > MAX_MOVE_ENTRIES {
                return Err(too_many(source));
            }
        }
    }
    Ok(Some(found))
}

pub(crate) async fn move_file(
    workspace: &Workspace,
    source: &str,
    destination: &str,
    overwrite: bool,
) -> Result<String, ToolError> {
    if workspace.runtime().is_some() {
        return remote_files::move_path(workspace, source, destination, overwrite).await;
    }
    let from = resolve_entry(workspace, source)?;
    let to = resolve_entry(workspace, destination)?;
    // Both locks at once, taken in the keys' order, so two moves cannot deadlock.
    let keys = [
        file_locks::key_of_place(&from),
        file_locks::key_of_place(&to),
    ];
    let _locks = file_locks::lock_many(&keys).await;
    let io_error = |error: io::Error| ToolError::Io(format!("{source}: {error}"));
    let invalid = |why: String| Err(ToolError::Invalid(why));
    let metadata = match fs::symlink_metadata(&from) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return invalid(format!("{source}: does not exist"));
        }
        Err(error) => return Err(io_error(error)),
    };
    if workspace.root().starts_with(&from) {
        return invalid(format!("{source}: is the workspace folder; not moved"));
    }
    // The same place in another letter case: a rename, not an overwrite.
    let case_only = file_locks::same_place(&from, &to) && from.file_name() != to.file_name();
    if !case_only {
        if file_locks::same_place(&from, &to) {
            return invalid(format!("{source}: source and destination are the same"));
        }
        if metadata.is_dir() && folded(&to).starts_with(&format!("{}/", folded(&from))) {
            return invalid(format!("{destination}: is inside {source}"));
        }
        if let Ok(there) = fs::symlink_metadata(&to) {
            if !overwrite {
                return invalid(format!(
                    "{destination}: already exists; pass overwrite to replace it"
                ));
            }
            if there.is_dir() || metadata.is_dir() {
                return invalid(format!(
                    "{destination}: a folder is never replaced, nor anything by a folder"
                ));
            }
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(io_error)?;
        }
    }
    // Language servers hear of every file that leaves or arrives, before it does.
    let mut touched = vec![from.clone(), to.clone()];
    for entry in move_entries(workspace, source).await?.unwrap_or_default() {
        touched.push(from.join(&entry));
        touched.push(to.join(&entry));
    }
    let (from, to, shown) = (from, to, source.to_string());
    tokio::task::spawn_blocking(move || {
        crate::project_hooks::before_writes(&touched);
        rename_or_copy(&from, &to)
    })
    .await
    .map_err(|error| ToolError::Io(format!("{shown}: {error}")))?
    .map_err(|error| ToolError::Io(format!("{shown}: {error}")))?;
    Ok(format!("moved {source} to {destination}"))
}

fn rename_or_copy(from: &Path, to: &Path) -> io::Result<()> {
    if !hooks::fails("move_across_volumes", from) {
        match fs::rename(from, to) {
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {}
            other => return other,
        }
    }
    // Another volume: copy beside the destination, verify, and only then remove the source.
    let mut name = std::ffi::OsString::from(".");
    name.push(to.file_name().unwrap_or_default());
    name.push(format!(".{}.moving", std::process::id()));
    let partial = to.with_file_name(name);
    if fs::symlink_metadata(&partial).is_ok() {
        return Err(io::Error::other("a partial copy is in the way"));
    }
    let done = copy_tree(from, &partial)
        .and_then(|()| verify_tree(from, &partial))
        .and_then(|()| fs::rename(&partial, to));
    if done.is_err() {
        // Only what this call copied.
        let _ = remove_tree(&partial);
        return done;
    }
    remove_tree(from).map_err(|error| {
        io::Error::other(format!(
            "copied to the destination, but the source could not be removed: {error}"
        ))
    })
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(from)?;
    if metadata.file_type().is_symlink() {
        return copy_link(from, to);
    }
    if metadata.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        return fs::set_permissions(to, metadata.permissions());
    }
    if !metadata.is_file() {
        return Err(io::Error::other("holds something that is not a file"));
    }
    fs::copy(from, to).map(drop)
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt;
    let target = fs::read_link(from)?;
    if fs::symlink_metadata(from)?.file_type().is_symlink_dir() {
        std::os::windows::fs::symlink_dir(target, to)
    } else {
        std::os::windows::fs::symlink_file(target, to)
    }
}

fn verify_tree(from: &Path, to: &Path) -> io::Result<()> {
    let differs = || io::Error::other("the copy does not match the source");
    if hooks::fails("move_verify", from) {
        return Err(differs());
    }
    let (a, b) = (fs::symlink_metadata(from)?, fs::symlink_metadata(to)?);
    if a.file_type().is_symlink() {
        return (fs::read_link(from)? == fs::read_link(to)?)
            .then_some(())
            .ok_or_else(differs);
    }
    if a.is_dir() {
        if fs::read_dir(from)?.count() != fs::read_dir(to)?.count() {
            return Err(differs());
        }
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            verify_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    if a.len() != b.len() || !same_bytes(from, to)? {
        return Err(differs());
    }
    Ok(())
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    use std::io::BufRead;
    let mut a = io::BufReader::new(fs::File::open(a)?);
    let mut b = io::BufReader::new(fs::File::open(b)?);
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let n = left.len().min(right.len());
        if n == 0 {
            return Ok(left.len() == right.len());
        }
        if left[..n] != right[..n] {
            return Ok(false);
        }
        a.consume(n);
        b.consume(n);
    }
}

/// Removes a file, a link or a folder; a link is removed, never what it points to.
fn remove_tree(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        // Windows removes a link to a folder only as a folder.
        fs::remove_file(path).or_else(|_| fs::remove_dir(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Invocation;

    async fn run(workspace: &Workspace, arguments: &str) -> Result<String, ToolError> {
        Invocation::parse("move_file", arguments)?
            .execute(workspace)
            .await
    }

    fn setup() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "a").unwrap();
        fs::write(dir.path().join("b.txt"), "b").unwrap();
        fs::create_dir(dir.path().join("d")).unwrap();
        fs::write(dir.path().join("d/e.txt"), "e").unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        (dir, workspace)
    }

    #[tokio::test]
    async fn refuses_existing_missing_and_into_itself() {
        let (dir, ws) = setup();
        for arguments in [
            r#"{"source":"a.txt","destination":"b.txt"}"#,
            r#"{"source":"d","destination":"d/f/g"}"#,
            r#"{"source":"no.txt","destination":"c.txt"}"#,
            r#"{"source":"a.txt","destination":"d","overwrite":true}"#,
        ] {
            assert!(run(&ws, arguments).await.is_err(), "{arguments}");
        }
        assert_eq!(fs::read_to_string(dir.path().join("b.txt")).unwrap(), "b");
        let replace = r#"{"source":"a.txt","destination":"b.txt","overwrite":true}"#;
        run(&ws, replace).await.unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("b.txt")).unwrap(), "a");
    }

    #[tokio::test]
    async fn a_case_only_rename_and_a_folder_move() {
        let (dir, ws) = setup();
        run(&ws, r#"{"source":"a.txt","destination":"A.txt"}"#)
            .await
            .unwrap();
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|n| n == "A.txt"), "{names:?}");
        assert_eq!(move_entries(&ws, "d").await.unwrap().unwrap(), ["e.txt"]);
        run(&ws, r#"{"source":"d","destination":"new/d2"}"#)
            .await
            .unwrap();
        assert!(dir.path().join("new/d2/e.txt").is_file());
    }

    #[tokio::test]
    async fn across_volumes_the_source_goes_only_after_a_verified_copy() {
        let (dir, ws) = setup();
        let needle = format!("{}/d", dir.path().file_name().unwrap().to_string_lossy());
        let _across = hooks::install("move_across_volumes", &needle);
        let failing = hooks::install("move_verify", &needle);
        let arguments = r#"{"source":"d","destination":"moved"}"#;
        assert!(run(&ws, arguments).await.is_err());
        assert!(dir.path().join("d/e.txt").is_file());
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            3,
            "no partial copy"
        );
        drop(failing);
        run(&ws, arguments).await.unwrap();
        assert!(!dir.path().join("d").exists());
        assert!(dir.path().join("moved/e.txt").is_file());
    }

    /// The calls that name a path under `.0`: other tests share the hook list.
    struct Told(String, std::sync::Mutex<Vec<Vec<PathBuf>>>);

    impl crate::ProjectHook for Told {
        fn before_write(&self, path: &Path) {
            self.before_writes(&[path.to_path_buf()]);
        }
        fn before_writes(&self, paths: &[PathBuf]) {
            if paths[0].to_string_lossy().contains(&self.0) {
                self.1.lock().unwrap().push(paths.to_vec());
            }
        }
        fn command_started(&self, _: &Path) {}
        fn command_ended(&self, _: &Path) {}
    }

    #[tokio::test]
    async fn a_folder_move_tells_the_hooks_every_path_in_one_call() {
        let (dir, ws) = setup();
        fs::write(dir.path().join("d/package.json"), "{}").unwrap();
        let name = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let told = std::sync::Arc::new(Told(name, std::sync::Mutex::default()));
        crate::add_project_hook(told.clone());
        run(&ws, r#"{"source":"d","destination":"moved"}"#)
            .await
            .unwrap();
        let calls = told.1.lock().unwrap();
        assert_eq!(calls.len(), 1);
        for path in ["d/package.json", "moved/package.json", "moved/e.txt"] {
            assert!(calls[0].iter().any(|told| told.ends_with(path)), "{path}");
        }
    }
}
