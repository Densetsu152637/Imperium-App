//! Validation and creation for the App-owned recovery directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::invalid;

/// Directory relative to the App data directory for durable GPU pauses.
pub const GPU_RECOVERY_DIR: &str = "gpu-recovery";

/// Creates the private directory if absent and verifies it before registering the sandbox guard.
pub fn prepare_gpu_recovery_dir(data: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    let data = std::path::absolute(data)?;
    #[cfg(windows)]
    for ancestor in data.ancestors() {
        let meta = fs::symlink_metadata(ancestor)?;
        if !meta.is_dir() || is_link(&meta) {
            return Err(invalid(
                "a GPU recovery directory ancestor is not a plain directory",
            ));
        }
        check_access(ancestor, imperium_ipc::Guard::Ancestor)?;
    }

    let dir = data.join(GPU_RECOVERY_DIR);
    let create = fs::DirBuilder::new();
    #[cfg(unix)]
    let create = {
        use std::os::unix::fs::DirBuilderExt;
        let mut create = create;
        create.mode(0o700);
        create
    };
    match create.create(&dir) {
        Ok(()) => {
            #[cfg(windows)]
            imperium_ipc::restrict_folder_to_current_user(&dir)?;
            #[cfg(unix)]
            fs::File::open(data)?.sync_all()?;
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    validate_directory(&dir)?;
    Ok(dir)
}

pub(super) fn validate_directory(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_link(&meta) || !private_mode(&meta) {
        return Err(invalid(
            "the GPU recovery directory is not a private regular directory",
        ));
    }
    #[cfg(windows)]
    check_access(path, imperium_ipc::Guard::Contents)?;
    Ok(())
}

pub(super) fn validate_file(
    #[cfg_attr(not(windows), allow(unused_variables))] path: &Path,
    meta: &fs::Metadata,
) -> io::Result<()> {
    if !meta.is_file() || is_link(meta) || !private_mode(meta) {
        return Err(invalid(
            "the GPU recovery journal is not a private regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(invalid("the GPU recovery journal has another name"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if imperium_ipc::link_count(&file)? != 1 {
            return Err(invalid("the GPU recovery journal has another name"));
        }
        check_access(path, imperium_ipc::Guard::Contents)?;
    }
    Ok(())
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

#[cfg(unix)]
fn private_mode(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn private_mode(_meta: &fs::Metadata) -> bool {
    true
}

#[cfg(windows)]
fn check_access(path: &Path, guard: imperium_ipc::Guard) -> io::Result<()> {
    match imperium_ipc::other_user_writer(path, guard)? {
        Some(who) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("another account ({who}) can change {}", path.display()),
        )),
        None => Ok(()),
    }
}
