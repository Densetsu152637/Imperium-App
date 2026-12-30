//! The AppContainer profile and the ACL grant to its SID.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP,
    TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, FreeSid, PSECURITY_DESCRIPTOR, PSID,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_IMPERSONATE, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath};

use super::{LocalMemory, hresult, wide, win32};

/// The file, in the user's local application data, that is locked while a profile is made. It is
/// the one `imperium-script` locks around making and deleting profiles.
const PROFILE_LOCK: &str = "imperium-appcontainer-profile.lock";

/// Waits for the user's one lock on making and deleting profiles; it is released when the file
/// is dropped, or with the process that holds it. Two of those calls at the same time, from any
/// of the user's processes, can delete a profile that exists (`CreateAppContainerProfile` rolls
/// back what it could not make), and its folder is then "file not found".
fn profile_lock() -> io::Result<File> {
    // The variable first, as `imperium-script` reads it. The confinement launcher runs with a
    // cleared environment, so there the user's known folder is asked for.
    let data = match std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => known_local_app_data()?,
    };
    let path = data.join(PROFILE_LOCK);
    let named =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(named)?;
    file.lock().map_err(named)?;
    Ok(file)
}

/// The current user's local application data folder, asked of Windows for this process's token,
/// without the environment.
fn known_local_app_data() -> io::Result<PathBuf> {
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process needs no closing; `token` is a valid out pointer.
    let ok = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_IMPERSONATE,
            &mut token,
        )
    };
    if ok == 0 {
        return Err(super::os_error("OpenProcessToken"));
    }
    // SAFETY: OpenProcessToken succeeded, so the handle is new and owned by nothing else.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut path: *mut u16 = std::ptr::null_mut();
    // SAFETY: the folder id is a constant, the token is open with the rights the call needs and
    // `path` is a valid out pointer. The result is CoTaskMem memory, freed below.
    let result = unsafe {
        SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, token.as_raw_handle(), &mut path)
    };
    let found =
        hresult(result, "SHGetKnownFolderPath").map(|()| PathBuf::from(read_wide_raw(path)));
    // SAFETY: `path` was allocated by `SHGetKnownFolderPath` with CoTaskMemAlloc, or is null
    // (which CoTaskMemFree accepts); it is freed whether or not the call succeeded.
    unsafe { CoTaskMemFree(path.cast()) };
    found
}

/// An AppContainer profile of the current user, with no capabilities: no network (loopback too),
/// no home folder and no other user data, whatever the user's own access.
#[derive(Debug)]
pub struct AppContainer {
    name: String,
    sid: PSID,
}

// SAFETY: the SID is immutable memory this value owns and frees on drop; Win32 reads of a SID
// from several threads are safe.
unsafe impl Send for AppContainer {}
// SAFETY: as above; no method mutates the SID.
unsafe impl Sync for AppContainer {}

impl AppContainer {
    /// Opens the profile `name`, creating it when it does not exist. The name is letters,
    /// digits, `.`, `-` and `_`, up to 64 characters.
    pub fn open_or_create(name: &str) -> io::Result<AppContainer> {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an AppContainer name is 1 to 64 letters, digits, `.`, `-` or `_`",
            ));
        }
        let wide_name = wide(OsStr::new(name))?;
        // Held until the profile's folder has been checked.
        let _lock = profile_lock()?;
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: `wide_name` is nul-terminated and outlives the call; the capability list is
        // empty (null with a count of 0); `sid` is a valid out pointer. On success the SID is
        // owned here and freed with `FreeSid` in `Drop`.
        let created = unsafe {
            CreateAppContainerProfile(
                wide_name.as_ptr(),
                wide_name.as_ptr(),
                wide_name.as_ptr(),
                std::ptr::null(),
                0,
                &mut sid,
            )
        };
        if created < 0 {
            // Usually `ALREADY_EXISTS`: an earlier start made the profile, so derive its SID.
            // Any other failure (no loaded user profile, say) still allows the derived SID; the
            // folder check below decides whether the profile is usable.
            // SAFETY: as above; the derived SID is owned the same way.
            let derived =
                unsafe { DeriveAppContainerSidFromAppContainerName(wide_name.as_ptr(), &mut sid) };
            hresult(derived, "DeriveAppContainerSidFromAppContainerName")?;
        }
        if sid.is_null() {
            return Err(io::Error::other("the AppContainer SID is missing"));
        }
        let container = AppContainer {
            name: name.to_owned(),
            sid,
        };
        // A profile that was not made has no folder: fail here, not in a launch.
        if !container.folder()?.is_dir() {
            if created < 0 {
                hresult(created, "CreateAppContainerProfile")?;
            }
            return Err(io::Error::other("the AppContainer's folder is missing"));
        }
        Ok(container)
    }

    /// The profile's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The SID as a pointer, valid while `self` lives.
    pub(super) fn sid_ptr(&self) -> PSID {
        self.sid
    }

    /// The SID in string form (`S-1-15-2-...`).
    pub fn sid_string(&self) -> io::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `self.sid` is a valid SID; `text` is a valid out pointer. The result is a
        // LocalAlloc'd string, read until its nul and freed through `LocalMemory`.
        let ok = unsafe { ConvertSidToStringSidW(self.sid, &mut text) };
        if ok == 0 {
            return Err(super::os_error("ConvertSidToStringSidW"));
        }
        let owned = LocalMemory(text.cast());
        Ok(read_wide(text, &owned))
    }

    /// The container's own folder, `%LOCALAPPDATA%\Packages\<name>\AC` (what
    /// `GetAppContainerFolderPath` returns): the profile's folder the container can write.
    pub fn folder(&self) -> io::Result<PathBuf> {
        let sid = self.sid_string()?;
        let wide_sid = wide(OsStr::new(&sid))?;
        let mut path: *mut u16 = std::ptr::null_mut();
        // SAFETY: `wide_sid` is nul-terminated and outlives the call; `path` is a valid out
        // pointer. The result is CoTaskMem memory, read until its nul and freed below.
        let result = unsafe { GetAppContainerFolderPath(wide_sid.as_ptr(), &mut path) };
        hresult(result, "GetAppContainerFolderPath")?;
        let text = read_wide_raw(path);
        // SAFETY: `path` was allocated by `GetAppContainerFolderPath` with CoTaskMemAlloc.
        unsafe { CoTaskMemFree(path.cast()) };
        Ok(PathBuf::from(text))
    }

    /// The container's own temporary folder (`Temp` in [`folder`](Self::folder), so
    /// `Packages\<name>\AC\Temp`), created when missing. The container can write there and
    /// nowhere else outside its own folder.
    pub fn temp_folder(&self) -> io::Result<PathBuf> {
        let temp = self.folder()?.join("Temp");
        std::fs::create_dir_all(&temp)?;
        Ok(temp)
    }

    /// The `%LOCALAPPDATA%` the container's folder is under (its folder without
    /// `Packages\<name>\AC`). An AppContainer launch takes `LOCALAPPDATA` from the environment
    /// it is given and points it, `TEMP` and `TMP` at `LOCALAPPDATA\Packages\<name>\AC` and its
    /// `Temp`, so this is the value to give for the container to get its own folders.
    pub fn local_app_data(&self) -> io::Result<PathBuf> {
        let folder = self.folder()?;
        let names: Vec<&OsStr> = folder.iter().rev().take(3).collect();
        let shaped = names.len() == 3
            && names[0].eq_ignore_ascii_case("AC")
            && names[2].eq_ignore_ascii_case("Packages");
        match folder.ancestors().nth(3) {
            Some(local) if shaped => Ok(local.to_path_buf()),
            _ => Err(io::Error::other(format!(
                "the AppContainer folder {} is not under Packages\\<name>\\AC",
                folder.display()
            ))),
        }
    }
}

impl Drop for AppContainer {
    fn drop(&mut self) {
        // SAFETY: the SID came from `CreateAppContainerProfile` or
        // `DeriveAppContainerSidFromAppContainerName`, both freed with `FreeSid`, and nothing
        // else owns it.
        unsafe { FreeSid(self.sid) };
    }
}

/// The text of a nul-terminated wide string. `_owner` proves the memory is still owned.
fn read_wide(text: *const u16, _owner: &LocalMemory) -> String {
    read_wide_raw(text)
}

fn read_wide_raw(text: *const u16) -> String {
    let mut length = 0usize;
    // SAFETY: callers pass a nul-terminated string from a Win32 call, so every read up to and
    // including the nul is inside it.
    unsafe {
        while *text.add(length) != 0 {
            length += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
    }
}

/// Grants the AppContainer read and execute access to `root` and everything under it (a later
/// file or folder inherits it), on top of the folder's existing access. Nothing is removed. The
/// grant is to the container's own SID, never to `ALL APPLICATION PACKAGES`, so no other
/// AppContainer gains it. `root` must be an existing absolute folder that is not a drive root.
pub fn grant_read_execute(container: &AppContainer, root: &Path) -> io::Result<()> {
    if !root.is_absolute() || root.parent().is_none() || !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is not an existing absolute folder below a drive root",
                root.display()
            ),
        ));
    }
    grant(container, root)
}

/// [`grant_read_execute`] for one file (a program a container is to run).
pub fn grant_read_execute_file(container: &AppContainer, file: &Path) -> io::Result<()> {
    if !file.is_absolute() || !file.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not an existing absolute file", file.display()),
        ));
    }
    grant(container, file)
}

/// Adds the read and execute entry to `root`'s access list.
fn grant(container: &AppContainer, root: &Path) -> io::Result<()> {
    let path = wide(root.as_os_str())?;
    let mut old: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `path` is nul-terminated and outlives the call; the owner, group and SACL out
    // pointers may be null for the information asked for (the DACL only); `old` and `descriptor`
    // are valid out pointers. `old` points inside `descriptor`, which is freed through
    // `LocalMemory` after the last use of `old`.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    win32(status, "GetNamedSecurityInfoW")?;
    let _descriptor = LocalMemory(descriptor);

    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: container.sid_ptr().cast(),
        },
    };
    let mut merged: *mut ACL = std::ptr::null_mut();
    // SAFETY: one valid entry whose trustee SID outlives the call; `old` is the folder's current
    // DACL (or null) and stays valid because `_descriptor` lives; `merged` is a valid out
    // pointer to a LocalAlloc'd ACL, freed through `LocalMemory`.
    let status = unsafe { SetEntriesInAclW(1, &access, old, &mut merged) };
    win32(status, "SetEntriesInAclW")?;
    let _merged = LocalMemory(merged.cast());

    // SAFETY: `path` is nul-terminated; only the DACL is set and `merged` is a valid ACL that
    // outlives the call. The inheritance flags are left as the folder has them (no
    // PROTECTED or UNPROTECTED flag), so the folder keeps taking its parent's access as before.
    let status = unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            merged,
            std::ptr::null(),
        )
    };
    win32(status, "SetNamedSecurityInfoW")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process with a cleared environment must lock the same file as one that has the variable.
    #[test]
    fn confine_the_known_local_app_data_folder_is_the_one_the_variable_names() {
        let variable = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
        let known = known_local_app_data().expect("the known folder");
        assert!(
            known.as_os_str().eq_ignore_ascii_case(&variable),
            "{known:?} is not {variable:?}"
        );
    }
}
