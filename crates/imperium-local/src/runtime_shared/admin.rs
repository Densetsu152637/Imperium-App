use super::*;

/// `Ok` when only administrators (or root) can change `path` and every folder above it: on
/// Windows its owner is the system, Administrators or TrustedInstaller and no other account is
/// allowed to write, delete or re-permission it (the first `strict` parts, counted from `path`
/// up, may not even gain a new file, so no DLL can be planted beside a program); on Unix each
/// is owned by root and writable by no one else (a group-writable folder only for group 0).
/// Otherwise why not. Links in `path` are resolved first.
pub fn admin_only(path: &Path, strict: usize) -> Result<(), String> {
    let path =
        std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
    for (depth, part) in path.ancestors().enumerate() {
        if part.as_os_str().is_empty() {
            continue;
        }
        part_admin_only(part, depth < strict)?;
    }
    Ok(())
}

/// `Ok` when nobody but an administrator can change anything in the folder `root`, the folders
/// above it, or a file in the `above` nearest of them, and this process cannot either (it runs
/// without administrator rights, so what it starts cannot). Every file is looked at, since one can
/// be more open than its folder; a link is refused, for what it leads to is not looked at.
/// Otherwise why not. The answer holds while the process runs: only an administrator can change it.
pub fn folder_admin_only(root: &Path, above: usize) -> Result<(), String> {
    let root =
        std::fs::canonicalize(root).map_err(|error| format!("{}: {error}", root.display()))?;
    admin_only(&root, above + 1)?;
    let mut folders = vec![root];
    while let Some(folder) = folders.pop() {
        let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
        for entry in std::fs::read_dir(&folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(failed)?);
            if kind.is_dir() {
                part_admin_only(&path, true)?;
                folders.push(path);
            } else if kind.is_file() {
                part_admin_only(&path, true)?;
                // Opened, never changed: an elevated process passes the check of the accounts.
                if std::fs::OpenOptions::new().write(true).open(&path).is_ok() {
                    return Err(format!("this process can change {}", path.display()));
                }
            } else {
                return Err(format!("{} is a link", path.display()));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn part_admin_only(part: &Path, strict: bool) -> Result<(), String> {
    let guard = if strict {
        imperium_ipc::Guard::Contents
    } else {
        imperium_ipc::Guard::Ancestor
    };
    match imperium_ipc::other_writer(part, guard) {
        Ok(None) => Ok(()),
        Ok(Some(who)) => Err(format!("{} can be changed by {who}", part.display())),
        Err(error) => Err(format!("{}: {error}", part.display())),
    }
}

#[cfg(unix)]
pub(super) fn part_admin_only(part: &Path, _strict: bool) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta =
        std::fs::symlink_metadata(part).map_err(|error| format!("{}: {error}", part.display()))?;
    let mode = meta.mode();
    if meta.uid() != 0 {
        return Err(format!("{} is not owned by root", part.display()));
    }
    if mode & 0o002 != 0 || (mode & 0o020 != 0 && meta.gid() != 0) {
        return Err(format!("{} is writable by others", part.display()));
    }
    Ok(())
}

#[cfg(not(any(windows, unix)))]
pub(super) fn part_admin_only(part: &Path, _strict: bool) -> Result<(), String> {
    Err(format!(
        "{}: permissions cannot be checked here",
        part.display()
    ))
}

/// Whether the program an elevated install would run (this executable) can be changed only by
/// administrators: it and the folder it is in may not be written, and no folder above it
/// renamed, by another account. Imperium installed for one user (in their own folders) fails,
/// and then nothing is ever run elevated.
pub fn program_admin_only() -> Result<(), String> {
    trusted_program().map(|_| ())
}

/// This executable's path with every link resolved, once [`admin_only`] passed for exactly
/// that path: the path the elevated run is started from, so what was checked is what runs
/// (a link the user controls, such as the folder the daemon was started through, cannot be
/// re-pointed in between). Else why not ([`program_admin_only`]).
pub fn trusted_program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    checked_program(&exe, |program| admin_only(program, 2))
}

/// `exe` with its links resolved, after `check` passed for that resolved path; it is the path
/// returned, in a form a program can be started from (no `\\?\` prefix where none is needed).
pub(super) fn checked_program(
    exe: &Path,
    check: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let program =
        dunce::canonicalize(exe).map_err(|error| format!("{}: {error}", exe.display()))?;
    check(&program)?;
    Ok(program)
}

/// Makes the machine-wide `runtimes` folder administrators-only (Windows: a protected list,
/// system and administrators full, users read and run; Unix: mode 0755) and checks that it and
/// every folder above it are ([`admin_only`]).
pub type Secure = fn(&Path) -> Result<(), String>;

/// [`Secure`] for real machine-wide folders.
pub fn secure_machine_folder(runtimes: &Path) -> Result<(), String> {
    #[cfg(windows)]
    imperium_ipc::restrict_folder_to_administrators(runtimes)
        .map_err(|error| format!("{}: {error}", runtimes.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(runtimes, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("{}: {error}", runtimes.display()))?;
    }
    admin_only(runtimes, 1)
}
