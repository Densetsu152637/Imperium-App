//! Data folders with known permissions, whatever the machine's temporary folder allows.

#[cfg(windows)]
use std::path::Path;

use tempfile::TempDir;

/// A data folder only this account can change. On Windows it is made in the profile, where the
/// app keeps its data: a temporary folder may let other accounts in.
pub(crate) fn private_data() -> TempDir {
    #[cfg(windows)]
    {
        let profile = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is set");
        let dir = tempfile::Builder::new()
            .prefix("imperium-test-")
            .tempdir_in(profile)
            .unwrap();
        imperium_ipc::restrict_folder_to_current_user(dir.path()).unwrap();
        dir
    }
    #[cfg(not(windows))]
    tempfile::tempdir().unwrap()
}

/// Gives the folder at `path` to this account, and `rights` (as SDDL writes them) on it to `sid`.
/// What is made in it inherits both.
#[cfg(windows)]
pub(crate) fn grant(path: &Path, sid: &str, rights: &str) {
    let user = imperium_ipc::current_user_sid().unwrap();
    let sddl = format!("D:P(A;OICI;FA;;;{user})(A;OICI;{rights};;;{sid})");
    imperium_ipc::set_folder_access(path, &sddl).unwrap();
}

/// An account of another machine, so nobody here.
#[cfg(windows)]
pub(crate) const OTHER_ACCOUNT: &str = "S-1-5-21-1-2-3-1001";
/// A capability of a packaged app, as Windows puts it on `AppData`.
#[cfg(windows)]
pub(crate) const CAPABILITY: &str =
    "S-1-15-3-3341216897-4095693681-4044676149-3869843891-295116153-1837759590-1619291860";
/// "Modify", as a shared temporary folder grants it: everything but changing the permissions.
#[cfg(windows)]
pub(crate) const MODIFY: &str = "0x1301bf";
