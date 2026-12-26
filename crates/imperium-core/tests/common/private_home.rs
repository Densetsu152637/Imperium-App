//! A home folder for tests that need the GPU recovery journal to be kept.

/// A home only this account can change. On Windows it is made in the profile, where the app
/// keeps its data: a temporary folder may let other accounts in, and the daemon keeps no journal
/// below such a folder.
pub(crate) fn private_home() -> tempfile::TempDir {
    #[cfg(windows)]
    {
        let profile = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is set");
        let home = tempfile::Builder::new()
            .prefix("imperium-test-")
            .tempdir_in(profile)
            .unwrap();
        imperium_ipc::restrict_folder_to_current_user(home.path()).unwrap();
        home
    }
    #[cfg(not(windows))]
    tempfile::tempdir().unwrap()
}
