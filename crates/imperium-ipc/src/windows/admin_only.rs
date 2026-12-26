//! Whether only administrators can change a file or folder: the check that a program is safe to
//! run elevated (no other account can replace it or plant a DLL beside it), and that a
//! machine-wide folder every account reads from was written by an administrator only.

use std::ffi::c_void;
use std::io;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
    OWNER_SECURITY_INFORMATION, PSID,
};

use super::{Descriptor, current_user_sid, set_protected_dacl, take_wide, wide_path};

/// The accounts trusted to change a machine-wide file: the system, the Administrators group and
/// TrustedInstaller (which owns Windows' own folders).
const TRUSTED: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

const FILE_WRITE_DATA: u32 = 0x2; // also FILE_ADD_FILE on a folder
const FILE_APPEND_DATA: u32 = 0x4; // also FILE_ADD_SUBDIRECTORY on a folder
const FILE_DELETE_CHILD: u32 = 0x40;
const DELETE: u32 = 0x1_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const INHERIT_ONLY_ACE: u8 = 0x8;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;
const ACCESS_DENIED_ACE_TYPE: u8 = 0x1;
const ACCESS_DENIED_OBJECT_ACE_TYPE: u8 = 0x6;
const ACCESS_ALLOWED_CALLBACK_ACE_TYPE: u8 = 0x9;
const ACCESS_DENIED_CALLBACK_ACE_TYPE: u8 = 0xA;
const ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE: u8 = 0xC;

/// What another account must not be able to do to one part of a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// The file or folder itself: no writing, adding to, deleting from, replacing or changing
    /// its permissions or owner (a folder a program is run from: no DLL planted in it).
    Contents,
    /// A folder above it: no deleting or renaming its children (which would swap the path), or
    /// changing its permissions or owner. Adding a new entry is harmless (the root of the system
    /// drive lets every user make a folder).
    Ancestor,
}

impl Guard {
    fn rights(self) -> u32 {
        let tamper = DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE;
        match self {
            Guard::Contents => tamper | FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_DELETE_CHILD,
            Guard::Ancestor => tamper | FILE_DELETE_CHILD,
        }
    }
}

/// `None` when only the system, administrators and TrustedInstaller may change `path` as `guard`
/// describes (its owner is one of them and no allow entry gives anyone else such a right), else
/// who else may, such as `S-1-5-21-...` or `owner S-1-5-21-...`. An entry type this does not
/// read, or no DACL at all (everyone may), counts as someone else.
///
/// # Errors
///
/// When Windows cannot read the file's owner or permissions.
pub fn other_writer(path: &Path, guard: Guard) -> io::Result<Option<String>> {
    untrusted_access(path, guard.rights(), None)
}

/// Finds access outside the current user and host administrators. Contents must be private;
/// ancestors may be readable but may not allow another account to swap the guarded path.
///
/// # Errors
///
/// When Windows cannot verify the owner or permissions.
pub fn other_user_access(path: &Path, guard: Guard) -> io::Result<Option<String>> {
    const FILE_READ_DATA: u32 = 0x1; // also FILE_LIST_DIRECTORY on a folder
    const GENERIC_READ: u32 = 0x8000_0000;
    let mut rights = guard.rights();
    if guard == Guard::Contents {
        rights |= FILE_READ_DATA | GENERIC_READ;
    }
    untrusted_access(path, rights, Some(&current_user_sid()?))
}

fn untrusted_access(path: &Path, rights: u32, user: Option<&str>) -> io::Result<Option<String>> {
    let trusted = |sid: &str| TRUSTED.contains(&sid) || user == Some(sid);
    let wide = wide_path(path);
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: *mut c_void = null_mut();
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call; `owner`, `dacl` and
    // `descriptor` are valid out-pointers; the group and SACL are optional and null. `owner` and
    // `dacl` point into `descriptor`, which is freed (by `Descriptor`) only after their last use.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let _descriptor = Descriptor(descriptor);
    let owner = sid_text(owner)?;
    if !trusted(&owner) {
        return Ok(Some(format!("owner {owner}")));
    }
    if dacl.is_null() {
        return Ok(Some("everyone (no permissions set)".into()));
    }
    // SAFETY: `dacl` is a valid ACL inside the live descriptor.
    let count = unsafe { (*dacl).AceCount };
    for index in 0..u32::from(count) {
        let mut ace: *mut c_void = null_mut();
        // SAFETY: `index` is below the ACL's entry count; `ace` is a valid out-pointer.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every entry starts with an ACE_HEADER.
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        if header.AceFlags & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        match header.AceType {
            ACCESS_DENIED_ACE_TYPE
            | ACCESS_DENIED_OBJECT_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE => continue,
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_ALLOWED_CALLBACK_ACE_TYPE => {}
            other => return Ok(Some(format!("an entry of type {other}"))),
        }
        // SAFETY: an allow (or allow-callback) entry is laid out as ACCESS_ALLOWED_ACE, its SID
        // starting at `SidStart` inside the entry.
        let (mask, sid) = unsafe {
            let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
            (
                (*allowed).Mask,
                (&raw mut (*allowed).SidStart).cast::<c_void>(),
            )
        };
        if mask & rights == 0 {
            continue;
        }
        let sid = sid_text(sid)?;
        // CREATOR OWNER only means something when inherited; on the object itself it grants
        // nothing.
        if !trusted(&sid) && sid != "S-1-3-0" {
            return Ok(Some(sid));
        }
    }
    Ok(None)
}

fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = null_mut();
    // SAFETY: `sid` is valid for the call; `text` is a valid out-pointer.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(take_wide(text))
}

/// Gives the folder at `path` a protected DACL (no inherited entries) that files and subfolders
/// made in it inherit: full control for the system and administrators, read and run for users.
/// For the machine-wide runtime folder, made by the elevated install.
///
/// # Errors
///
/// When Windows refuses the change (the caller is not an administrator).
pub fn restrict_folder_to_administrators(path: &Path) -> io::Result<()> {
    set_protected_dacl(
        path,
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_of_the_users_own_is_not_administrators_only() {
        let dir = tempfile::tempdir().unwrap();
        let found = other_writer(dir.path(), Guard::Contents).unwrap();
        assert!(found.is_some(), "{found:?}");
    }

    #[test]
    fn permissive_user_owned_paths_are_not_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let sid = current_user_sid().unwrap();
        let private = format!("D:P(A;OICI;FA;;;{sid})");
        let permissive = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;WD)");
        set_protected_dacl(path, &permissive).unwrap();
        for guard in [Guard::Contents, Guard::Ancestor] {
            assert_eq!(
                other_user_access(path, guard).unwrap().as_deref(),
                Some("S-1-1-0"),
            );
        }
        set_protected_dacl(path, &private).unwrap();
        assert_eq!(other_user_access(path, Guard::Contents).unwrap(), None);
    }

    #[test]
    fn windows_own_programs_are_administrators_only() {
        let system = std::env::var_os("SystemRoot").map_or_else(
            || std::path::PathBuf::from(r"C:\Windows"),
            std::path::PathBuf::from,
        );
        let cmd = system.join("System32").join("cmd.exe");
        assert_eq!(other_writer(&cmd, Guard::Contents).unwrap(), None);
        assert_eq!(
            other_writer(&system.join("System32"), Guard::Contents).unwrap(),
            None
        );
        // The drive root lets users add folders, which an ancestor may allow.
        let root = cmd.ancestors().last().unwrap();
        assert_eq!(other_writer(root, Guard::Ancestor).unwrap(), None);
    }
}
