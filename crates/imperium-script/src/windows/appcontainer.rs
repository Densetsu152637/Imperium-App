//! The worker's AppContainer.
//!
//! A Low-integrity token alone still carries the user's SID, so a Low process can read every file
//! the user can read outside the labelled folders and can ask the Local Security Authority for the
//! user's Credential Manager entries (`CredReadW`). The confined launch
//! therefore also puts the worker in an AppContainer with no capabilities: the kernel checks a
//! second identity, the package SID, against every access list, and objects that do not name it
//! (or `ALL APPLICATION PACKAGES`) are closed to it, whatever they grant the user. That takes the
//! user's own files, the Credential Manager, the network and the daemon's endpoints out of reach.
//!
//! The worker needs only two things the user owns: its own executable (read and execute) and its
//! empty working folder (read). [`grant_read_execute`] adds the package SID to their access lists
//! when nothing grants it yet. A per-machine install under `Program Files` already grants `ALL
//! APPLICATION PACKAGES`, and is left alone.
//!
//! The profile is made once per user with `CreateAppContainerProfile` (it records the name under
//! the user's registry and makes a folder under `%LOCALAPPDATA%\Packages`); a later start finds it
//! there and derives the same SID. Two calls that make or delete a profile at the same time, from
//! any of the user's processes, can delete one that exists (`CreateAppContainerProfile` rolls back
//! what it could not make), and every launch in it then fails with "file not found": all of them
//! therefore hold one lock ([`profile_lock`]).
//!
//! The throwaway sandbox (`imperium-sandbox`) runs its commands in AppContainers of its own through
//! the same calls ([`make_profile`], [`capability_sid`], [`set_protected`]); nothing it does names
//! the worker's package SID.

use std::{
    cell::Cell,
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
    ptr,
    sync::OnceLock,
};

use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{
            ACCESS_MODE, ConvertSidToStringSidW, ConvertStringSidToSidW, EXPLICIT_ACCESS_W,
            GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT,
            SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        CopySid, DACL_SECURITY_INFORMATION, DeriveCapabilitySidsFromName, EqualSid, FreeSid,
        GetAce, GetAclInformation, GetLengthSid, GetSecurityDescriptorDacl, INHERIT_ONLY_ACE,
        Isolation::{
            CreateAppContainerProfile, DeleteAppContainerProfile,
            DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath,
        },
        NO_INHERITANCE, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT, SetFileSecurityW,
    },
    Storage::FileSystem::{FILE_EXECUTE, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_READ_DATA},
    System::Com::CoTaskMemFree,
};

use super::{Descriptor, wide};

/// The worker's AppContainer name (at most 64 characters, no spaces).
pub const NAME: &str = "Imperium.ScriptWorker";

/// `ALL APPLICATION PACKAGES`: an access list entry for it reaches every AppContainer.
pub const ALL_APPLICATION_PACKAGES: &str = "S-1-15-2-1";

/// `ALL RESTRICTED APPLICATION PACKAGES`: an entry for it reaches every container, restricted
/// (LPAC) ones included.
const ALL_RESTRICTED_APPLICATION_PACKAGES: &str = "S-1-15-2-2";

/// `ACCESS_ALLOWED_ACE_TYPE`.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

/// `GENERIC_READ | GENERIC_EXECUTE`, as an access list entry may hold them unmapped.
const GENERIC_READ_EXECUTE: u32 = 0x8000_0000 | 0x2000_0000;

/// `GENERIC_ALL`.
const GENERIC_ALL: u32 = 0x1000_0000;

/// The package SID, made once per daemon.
static PACKAGE_SID: OnceLock<Result<Sid, String>> = OnceLock::new();

/// A SID held in memory this code owns.
#[derive(Debug)]
pub struct Sid(Vec<u64>);

impl Sid {
    /// Copies the SID at `sid` (valid for the call).
    fn copy_from(sid: PSID) -> io::Result<Self> {
        // SAFETY: `sid` is a valid SID for the call.
        let len = unsafe { GetLengthSid(sid) };
        let mut buffer = vec![0_u64; (len as usize).div_ceil(8)];
        // SAFETY: `buffer` holds at least `len` bytes; `sid` is valid.
        if unsafe { CopySid(len, buffer.as_mut_ptr().cast(), sid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(buffer))
    }

    /// Parses SDDL SID text such as `S-1-15-2-1`.
    pub fn parse(text: &str) -> io::Result<Self> {
        let text = wide(text);
        let mut sid: PSID = ptr::null_mut();
        // SAFETY: `text` is NUL-terminated; `sid` is a valid out-pointer.
        if unsafe { ConvertStringSidToSidW(text.as_ptr(), &raw mut sid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let copied = Self::copy_from(sid);
        // SAFETY: allocated by the conversion with LocalAlloc, freed once.
        unsafe { LocalFree(sid) };
        copied
    }

    /// The SID as SDDL text (`S-1-15-2-...`).
    pub fn to_text(&self) -> io::Result<String> {
        let mut text: *mut u16 = ptr::null_mut();
        // SAFETY: the SID is valid while `self` lives; `text` is a valid out-pointer.
        if unsafe { ConvertSidToStringSidW(self.as_psid(), &raw mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `text` is a NUL-terminated string from LocalAlloc, read then freed once.
        let sid = unsafe {
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            sid
        };
        Ok(sid)
    }

    /// The SID, for calls that read it while `self` lives.
    #[must_use]
    pub fn as_psid(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }

    fn equals(&self, other: PSID) -> bool {
        // SAFETY: both are valid SIDs for the call.
        unsafe { EqualSid(self.as_psid(), other) != 0 }
    }
}

/// The worker's package SID, making its profile the first time. An error names what failed.
pub fn package_sid() -> Result<&'static Sid, String> {
    PACKAGE_SID
        .get_or_init(|| {
            make_profile(NAME, "Imperium code mode worker")
                .map_err(|err| format!("the profile {NAME}: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// The file, in the user's local application data, that is locked while a profile is made or
/// deleted.
const PROFILE_LOCK: &str = "imperium-appcontainer-profile.lock";

/// Waits for the user's one lock on making and deleting profiles; it is released when the file
/// is dropped, or with the process that holds it.
fn profile_lock() -> io::Result<File> {
    let data = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is not set"))?;
    let path = Path::new(&data).join(PROFILE_LOCK);
    let named = |err: io::Error| io::Error::new(err.kind(), format!("{}: {err}", path.display()));
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(named)?;
    file.lock().map_err(named)?;
    Ok(file)
}

/// Makes the AppContainer profile `name` (or finds it) and returns its package SID.
pub fn make_profile(name: &str, display: &str) -> io::Result<Sid> {
    let _lock = profile_lock()?;
    create_profile(name, display)
}

/// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`: what the folder of a profile Windows does not know
/// is asked for gets.
const NO_SUCH_PROFILE: i32 = 0x8007_0002_u32.cast_signed();

/// [`make_profile`], with the profile's folder. A profile can be left half made, its folder there
/// and Windows' record of it gone: making it again finds it there, so it stays without a folder for
/// good, and nothing starts in it. Such a profile is deleted and made again, under the one lock.
/// Its folder and what is in it go with it, so this is only for a container that keeps nothing.
/// Windows refuses both calls (access denied) while the folder's access lists shut the user out,
/// so they are opened to the user first ([`reopen_profile_folders`]).
/// A remake that does not recover the profile says what Windows answered to each call.
pub fn make_profile_with_folder(name: &str, display: &str) -> io::Result<(Sid, PathBuf)> {
    let _lock = profile_lock()?;
    let package = create_profile(name, display)?;
    // What Windows answered to the remake, when there was one: deleting, then creating.
    let (deleted, created) = (Cell::new(None), Cell::new(0));
    let folder = folder_or_remade(
        || profile_folder(&package),
        || {
            reopen_profile_folders(name);
            let name = wide(name);
            // SAFETY: a NUL-terminated name.
            deleted.set(Some(unsafe { DeleteAppContainerProfile(name.as_ptr()) }));
        },
        || create_answered(name, display).map(|(_, result)| created.set(result)),
    )
    .map_err(|error| match deleted.get() {
        Some(deleted) => remake_failed(&error, deleted, created.get()),
        None => error,
    })?;
    Ok((package, folder))
}

/// Gives the user and `SYSTEM`, and nobody else, full control of every folder of the profile
/// `name` under `%LOCALAPPDATA%\Packages`, so that it can be deleted. The user owns those folders,
/// so may set their access lists even when shut out. Links are neither followed nor changed, and
/// files are left alone (one may be a hard link to a file elsewhere): full control of a folder is
/// enough to delete what it holds. What cannot be opened is left; the deletion then answers.
fn reopen_profile_folders(name: &str) {
    // One plain component, so this never opens `Packages` itself or anything outside it.
    let mut parts = Path::new(name).components();
    let (Some(Component::Normal(_)), None) = (parts.next(), parts.next()) else {
        return;
    };
    let Some(data) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let Ok(user) = super::current_user_sid() else {
        return;
    };
    let open = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})");
    let mut pending = vec![Path::new(&data).join("Packages").join(name)];
    while let Some(folder) = pending.pop() {
        // A link or junction is not a directory to `symlink_metadata`.
        if !fs::symlink_metadata(&folder).is_ok_and(|found| found.is_dir()) {
            continue;
        }
        let _ = set_protected_alone(&folder, &open);
        if let Ok(entries) = fs::read_dir(&folder) {
            pending.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
}

/// `error`, of a profile that was to be remade, with the results of the calls that remade it.
fn remake_failed(error: &io::Error, deleted: i32, created: i32) -> io::Error {
    io::Error::new(
        error.kind(),
        format!(
            "{error}; remaking the profile did not recover it: DeleteAppContainerProfile \
             returned 0x{deleted:08x}, CreateAppContainerProfile 0x{created:08x}"
        ),
    )
}

/// What `folder` finds; if it finds no profile, what it finds after `delete` and `create`. The
/// second look is the proof, so a deletion that fails is not an error of its own.
fn folder_or_remade<T>(
    folder: impl Fn() -> io::Result<T>,
    delete: impl FnOnce(),
    create: impl FnOnce() -> io::Result<()>,
) -> io::Result<T> {
    match folder() {
        Err(error) if error.raw_os_error() == Some(NO_SUCH_PROFILE) => {
            delete();
            create()?;
            folder()
        }
        found => found,
    }
}

/// [`make_profile`] for a caller that holds [`profile_lock`].
fn create_profile(name: &str, display: &str) -> io::Result<Sid> {
    create_answered(name, display).map(|(sid, _)| sid)
}

/// [`create_profile`], with the `HRESULT` of `CreateAppContainerProfile`.
fn create_answered(name: &str, display: &str) -> io::Result<(Sid, i32)> {
    let wide_name = wide(name);
    let display = wide(display);
    let mut sid: PSID = ptr::null_mut();
    // SAFETY: NUL-terminated strings, no capabilities, and a valid out-pointer.
    let created = unsafe {
        CreateAppContainerProfile(
            wide_name.as_ptr(),
            display.as_ptr(),
            display.as_ptr(),
            ptr::null(),
            0,
            &raw mut sid,
        )
    };
    if created < 0 {
        // Usually `HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)`: an earlier start made it, so derive
        // its SID. Any other failure (no loaded user profile, say) still leaves the derived SID
        // usable: the launch is what proves the container works, and it fails closed.
        return profile_sid(name).map(|sid| (sid, created));
    }
    let copied = Sid::copy_from(sid);
    // SAFETY: the call returned a SID to be freed with FreeSid, freed once.
    unsafe { FreeSid(sid) };
    copied.map(|sid| (sid, created))
}

/// The package SID of the AppContainer `name`, whether or not its profile exists.
pub fn profile_sid(name: &str) -> io::Result<Sid> {
    let name = wide(name);
    let mut sid: PSID = ptr::null_mut();
    // SAFETY: a NUL-terminated name and a valid out-pointer.
    let derived = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &raw mut sid) };
    if derived < 0 {
        return Err(io::Error::from_raw_os_error(derived));
    }
    let copied = Sid::copy_from(sid);
    // SAFETY: the call returned a SID to be freed with FreeSid, freed once.
    unsafe { FreeSid(sid) };
    copied
}

/// The folder Windows made for the profile with this package SID
/// (`%LOCALAPPDATA%\Packages\<name>\AC`). An error when there is no such profile.
pub fn profile_folder(package: &Sid) -> io::Result<PathBuf> {
    let sid = wide(package.to_text()?);
    let mut path: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` is NUL-terminated; `path` is a valid out-pointer.
    let result = unsafe { GetAppContainerFolderPath(sid.as_ptr(), &raw mut path) };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    // SAFETY: `path` is a NUL-terminated string from CoTaskMemAlloc, read then freed once.
    let folder = unsafe {
        let len = (0..).take_while(|&i| *path.add(i) != 0).count();
        let folder = String::from_utf16_lossy(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path.cast());
        folder
    };
    Ok(PathBuf::from(folder))
}

/// Deletes the AppContainer profile `name` with its folder and registry keys. A profile that is
/// not there counts as deleted.
pub fn delete_profile(name: &str) -> io::Result<()> {
    let wide_name = wide(name);
    let _lock = profile_lock()?;
    // SAFETY: a NUL-terminated name.
    let result = unsafe { DeleteAppContainerProfile(wide_name.as_ptr()) };
    if result >= 0 {
        return Ok(());
    }
    let left = profile_sid(name)
        .and_then(|sid| profile_folder(&sid))
        .is_ok_and(|folder| folder.exists());
    if left {
        Err(io::Error::from_raw_os_error(result))
    } else {
        Ok(())
    }
}

/// The capability SID (`S-1-15-3-1024-...`) Windows derives from `name`.
pub fn capability_sid(name: &str) -> io::Result<Sid> {
    let name = wide(name);
    let mut groups: *mut PSID = ptr::null_mut();
    let mut group_count = 0_u32;
    let mut sids: *mut PSID = ptr::null_mut();
    let mut count = 0_u32;
    // SAFETY: a NUL-terminated name and four valid out-pointers.
    let derived = unsafe {
        DeriveCapabilitySidsFromName(
            name.as_ptr(),
            &raw mut groups,
            &raw mut group_count,
            &raw mut sids,
            &raw mut count,
        )
    };
    if derived == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = if count == 0 {
        Err(io::Error::other("Windows derived no capability SID"))
    } else {
        // SAFETY: `sids` holds `count` valid SIDs, at least one.
        Sid::copy_from(unsafe { *sids })
    };
    for (list, len) in [(groups, group_count), (sids, count)] {
        for index in 0..len as usize {
            // SAFETY: each array holds `len` SIDs from LocalAlloc, each freed once.
            unsafe { LocalFree(*list.add(index)) };
        }
        // SAFETY: the array itself is from LocalAlloc, freed once.
        unsafe { LocalFree(list.cast()) };
    }
    sid
}

/// Makes `path` readable and executable by the worker's AppContainer: unless an entry already
/// grants it to the package SID or to `ALL APPLICATION PACKAGES`, adds one for the package SID.
/// `inherit` makes the entry apply to what a folder holds too.
pub fn grant_read_execute(path: &Path, inherit: bool) -> Result<(), String> {
    let package = package_sid()?;
    let all = Sid::parse(ALL_APPLICATION_PACKAGES).map_err(|err| err.to_string())?;
    if lets_read(path, &[package, &all])? {
        return Ok(());
    }
    add_read_execute(path, inherit, package).map_err(|err| {
        format!(
            "cannot let the worker's AppContainer read {}: {err}",
            path.display()
        )
    })
}

/// Adds an entry for `sid` that grants read and execute on `path`; `inherit` makes it apply to what
/// a folder holds too.
pub fn add_read_execute(path: &Path, inherit: bool, sid: &Sid) -> io::Result<()> {
    add_entry(
        path,
        GRANT_ACCESS,
        FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
        inherit,
        sid,
    )
}

/// Whether `path`'s access list has an entry that grants one of `sids` read and execute.
pub fn lets_read(path: &Path, sids: &[&Sid]) -> Result<bool, String> {
    let name = wide(path);
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `name` is NUL-terminated; only the access list is asked for, into valid
    // out-pointers; the descriptor that holds it is freed below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut dacl,
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(format!(
            "cannot read the access list of {}: {}",
            path.display(),
            io::Error::from_raw_os_error(status as i32)
        ));
    }
    // SAFETY: `dacl` points into `descriptor`, alive until it is freed below.
    let granted = unsafe { grants(dacl, sids) };
    // SAFETY: allocated by GetNamedSecurityInfoW with LocalAlloc, freed once.
    unsafe { LocalFree(descriptor) };
    Ok(granted)
}

/// The closing of the daemon's folders to the worker's container, for one daemon: the SIDs an
/// entry must not allow, and the user an access list keeps when nothing else would remain.
#[derive(Debug, Clone)]
pub struct Closing {
    /// The worker's package SID, as SDDL text.
    pub package: String,
    /// The daemon's user SID, as SDDL text.
    pub user: String,
}

impl Closing {
    /// The closing for this daemon: the worker's package SID (made the first time) and its user.
    pub fn current() -> Result<Self, String> {
        let package = package_sid()?
            .to_text()
            .map_err(|err| format!("the profile {NAME}: {err}"))?;
        let user = super::current_user_sid().map_err(|err| format!("the daemon's user: {err}"))?;
        Ok(Self { package, user })
    }

    /// Whether the access list part of `sddl` lets the worker's container in: no access list at
    /// all (no `D:` part, or `D:NO_ACCESS_CONTROL`: everyone may do anything), or an allow entry
    /// (effective or inheritable) for `ALL APPLICATION PACKAGES` (`AC`), `ALL RESTRICTED
    /// APPLICATION PACKAGES` or the worker's package SID. Another container's package or
    /// capability SID (the CAS container's grant on its runtime folder) does not reach the worker
    /// and is kept.
    #[must_use]
    pub fn opens(&self, sddl: &str) -> bool {
        dacl_part(sddl).is_none_or(|dacl| {
            dacl.contains("NO_ACCESS_CONTROL") || entries(dacl).any(|ace| self.allows(ace))
        })
    }

    /// Whether `sddl` is the access list of a folder whose closing was finished: protected, not
    /// open to the worker's container, and holding the entry [`Self::finished`] adds.
    #[must_use]
    pub fn is_finished(&self, sddl: &str) -> bool {
        is_protected(sddl) && !self.opens(sddl) && self.has_finished_entry(sddl)
    }

    /// Whether `sddl` holds the entry [`Self::finished`] adds.
    #[must_use]
    pub fn has_finished_entry(&self, sddl: &str) -> bool {
        dacl_part(sddl)
            .into_iter()
            .flat_map(entries)
            .any(|ace| self.finishes(ace))
    }

    /// The protected access list `D:P...` holding `sddl`'s entries, inherited ones made explicit,
    /// without the entries [`Self::opens`] finds and without the entry of [`Self::finished`], so
    /// a folder being closed again is not taken for a finished one. When no allow entry would
    /// remain (none at all, only deny entries, or `sddl` has no access list), full control for the
    /// owner, `SYSTEM`, the Administrators and the daemon's user is added after what remains, so
    /// nobody is locked out.
    #[must_use]
    pub fn closed(&self, sddl: &str) -> String {
        format!("D:P{}", self.kept(sddl))
    }

    /// [`Self::closed`], with one entry in front that records that everything the folder holds
    /// was checked: it denies the folder itself (it is not inherited) to the worker's package
    /// SID, which nothing allows anyway. The protected list alone is no such record, because it
    /// is set before the check, and stays when the check fails or the daemon ends before it.
    #[must_use]
    pub fn finished(&self, sddl: &str) -> String {
        format!("D:P(D;;FA;;;{}){}", self.package, self.kept(sddl))
    }

    /// The entries of [`Self::closed`].
    fn kept(&self, sddl: &str) -> String {
        let mut kept = String::new();
        let null = dacl_part(sddl).is_none_or(|dacl| dacl.contains("NO_ACCESS_CONTROL"));
        if !null {
            for ace in dacl_part(sddl).into_iter().flat_map(entries) {
                if self.allows(ace) || self.finishes(ace) {
                    continue;
                }
                let mut fields: Vec<String> = ace.split(';').map(str::to_owned).collect();
                if let Some(flags) = fields.get_mut(1) {
                    *flags = flags
                        .as_bytes()
                        .chunks(2)
                        .filter(|code| *code != b"ID")
                        .map(|code| String::from_utf8_lossy(code).into_owned())
                        .collect();
                }
                kept.push('(');
                kept.push_str(&fields.join(";"));
                kept.push(')');
            }
        }
        if !entries(&kept).any(|ace| ace.starts_with("A;")) {
            kept.push_str(&format!(
                "(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{})",
                self.user
            ));
        }
        kept
    }

    /// Whether one entry is the one [`Self::finished`] adds.
    fn finishes(&self, ace: &str) -> bool {
        let fields: Vec<&str> = ace.split(';').collect();
        matches!(fields.as_slice(), ["D", "", _, _, _, sid, ..]
            if sid.eq_ignore_ascii_case(&self.package))
    }

    /// Whether one entry (`type;flags;rights;object;inherited object;sid`) allows a SID that
    /// reaches the worker's container.
    fn allows(&self, ace: &str) -> bool {
        let fields: Vec<&str> = ace.split(';').collect();
        let [kind, _, _, _, _, sid, ..] = fields.as_slice() else {
            return false;
        };
        matches!(*kind, "A" | "OA" | "XA" | "ZA")
            && (matches!(
                *sid,
                "AC" | ALL_APPLICATION_PACKAGES | ALL_RESTRICTED_APPLICATION_PACKAGES
            ) || sid.eq_ignore_ascii_case(&self.package))
    }
}

/// Closes the folder `path` (and everything it holds and will hold) to the worker's container,
/// given its access list `current` as SDDL ([`super::labels::access_of`]): the access list
/// [`Closing::closed`] makes, protected from what the folders above it would pass down. Windows
/// then propagates it to what the folder holds.
///
/// The `NO_READ_UP` label alone does not stop the worker once it runs in its AppContainer: in
/// CI the container, at Low, read files under the Medium `NO_READ_UP` label whose access
/// list granted its package SID, where a plain Low process was refused the same files; an
/// inheritable entry denying `ALL APPLICATION PACKAGES` did not stop it either. The container's
/// own access check, which refuses whatever names none of its SIDs, did. So the daemon's folders
/// name none of them.
pub fn close_to_containers(path: &Path, current: &str, closing: &Closing) -> Result<(), String> {
    set_protected(path, &closing.closed(current))
}

/// Records on the folder `path`, whose access list is `current`, that everything it holds was
/// found closed ([`Closing::finished`]). Call it only after that check.
pub fn finish_closing(path: &Path, current: &str, closing: &Closing) -> Result<(), String> {
    set_protected(path, &closing.finished(current))
}

/// Sets `path`'s access list to `closed`, a protected one (`D:P...`), which Windows propagates.
pub fn set_protected(path: &Path, closed: &str) -> Result<(), String> {
    let descriptor = Descriptor::from_sddl(closed).map_err(|err| {
        format!(
            "cannot close {} to AppContainers ({closed}): {err}",
            path.display()
        )
    })?;
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: the descriptor is valid; all out-pointers are valid.
    let read = unsafe {
        GetSecurityDescriptorDacl(
            descriptor.as_ptr(),
            &raw mut present,
            &raw mut dacl,
            &raw mut defaulted,
        )
    };
    if read == 0 || present == 0 || dacl.is_null() {
        return Err(format!(
            "cannot close {} to AppContainers: no access list in {closed} ({})",
            path.display(),
            io::Error::last_os_error()
        ));
    }
    let name = wide(path);
    // SAFETY: `name` is NUL-terminated; `dacl` points into `descriptor`, alive for the call; only
    // the access list is set, protected.
    let status = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    if status != 0 {
        return Err(format!(
            "cannot close {} to AppContainers: {}",
            path.display(),
            io::Error::from_raw_os_error(status as i32)
        ));
    }
    Ok(())
}

/// Sets the access list of `path` alone to `closed`, a protected one (`D:P...`). Unlike
/// [`set_protected`] it changes nothing `path` holds, so it is safe where that may be a link.
pub fn set_protected_alone(path: &Path, closed: &str) -> io::Result<()> {
    let descriptor = Descriptor::from_sddl(closed)?;
    let name = wide(path);
    // SAFETY: `name` is NUL-terminated; the descriptor is valid for the call; only its access list
    // is read.
    let set = unsafe {
        SetFileSecurityW(
            name.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor.as_ptr(),
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether `sddl` is a protected access list (`D:P...`), which inherits nothing from above.
#[must_use]
pub fn is_protected(sddl: &str) -> bool {
    dacl_part(sddl).is_some_and(|dacl| {
        dacl.split('(')
            .next()
            .is_some_and(|flags| flags.starts_with('P'))
    })
}

/// The access list part of `sddl` (after `D:`, before any `S:`).
fn dacl_part(sddl: &str) -> Option<&str> {
    let dacl = sddl.split_once("D:")?.1;
    Some(dacl.split("S:").next().unwrap_or_default())
}

/// The entries of an access list part, each without its parentheses.
fn entries(dacl: &str) -> impl Iterator<Item = &str> {
    dacl.split('(').skip(1).map(|ace| ace.trim_end_matches(')'))
}

/// Merges one entry for `sid` into `path`'s access list (Windows orders a deny entry first and
/// propagates an inheritable one to what a folder holds).
fn add_entry(
    path: &Path,
    mode: ACCESS_MODE,
    rights: u32,
    inherit: bool,
    sid: &Sid,
) -> io::Result<()> {
    let name = wide(path);
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: as in `grant_read_execute`: only the access list, into valid out-pointers.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut dacl,
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: rights,
        grfAccessMode: mode,
        grfInheritance: if inherit {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            NO_INHERITANCE
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.as_psid().cast(),
        },
    };
    let mut merged: *mut ACL = ptr::null_mut();
    // SAFETY: one valid entry whose SID outlives the call; `dacl` is the current list (or null),
    // inside `descriptor`, still alive; `merged` is a valid out-pointer, freed below.
    let status = unsafe { SetEntriesInAclW(1, &raw const access, dacl, &raw mut merged) };
    // SAFETY: allocated by GetNamedSecurityInfoW with LocalAlloc, freed once; `merged` is a copy.
    unsafe { LocalFree(descriptor) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    // SAFETY: `name` is NUL-terminated; `merged` is a valid access list; only it is set.
    let status = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            merged,
            ptr::null(),
        )
    };
    // SAFETY: allocated by SetEntriesInAclW with LocalAlloc, freed once.
    unsafe { LocalFree(merged.cast()) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

/// Whether `dacl` has an allow entry, effective on the object itself, that grants one of `sids`
/// read and execute (or everything).
///
/// # Safety
///
/// `dacl` is null or a valid access list for the call.
unsafe fn grants(dacl: *const ACL, sids: &[&Sid]) -> bool {
    if dacl.is_null() {
        // No access list at all: everyone may do anything.
        return true;
    }
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` is valid; `size` is the structure the class names, with its size.
    if unsafe {
        GetAclInformation(
            dacl,
            (&raw mut size).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return false;
    }
    (0..size.AceCount).any(|index| {
        let mut ace: *mut std::ffi::c_void = ptr::null_mut();
        // SAFETY: `index` is below the count; `ace` is a valid out-pointer into `dacl`.
        if unsafe { GetAce(dacl, index, &raw mut ace) } == 0 {
            return false;
        }
        // SAFETY: every entry starts with its header.
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE
            || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
        {
            return false;
        }
        // SAFETY: an allow entry: its mask follows the header, then its SID.
        let allowed = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
        let mask = allowed.Mask;
        let reads = mask & (FILE_READ_DATA | FILE_EXECUTE) == FILE_READ_DATA | FILE_EXECUTE
            || mask & GENERIC_READ_EXECUTE == GENERIC_READ_EXECUTE
            || mask & GENERIC_ALL != 0;
        let sid: PSID = (&raw const allowed.SidStart).cast_mut().cast();
        reads && sids.iter().any(|candidate| candidate.equals(sid))
    })
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell, fs, io, os::windows::process::CommandExt, path::PathBuf, process, ptr,
    };

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, LUID},
        Security::{
            AdjustTokenPrivileges, ImpersonateSelf, LUID_AND_ATTRIBUTES, RevertToSelf,
            SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
        },
        System::Threading::{GetCurrentThread, OpenThreadToken},
    };

    use super::{
        Closing, NO_SUCH_PROFILE, delete_profile, folder_or_remade, is_protected,
        make_profile_with_folder, profile_sid, remake_failed, reopen_profile_folders,
        set_protected_alone,
    };
    use crate::windows::labels::access_of;

    /// Takes from this thread, until dropped, the rights to read and restore whatever an access
    /// list says. An administrator's program may have them switched on (a hosted runner's does), and
    /// is then not shut out by any list.
    struct HeldToAccessLists;

    impl HeldToAccessLists {
        fn new() -> io::Result<Self> {
            // `SeBackupPrivilege` and `SeRestorePrivilege`, the same on every Windows.
            const BACKUP: u32 = 17;
            const RESTORE: u32 = 18;
            // SAFETY: takes a level only; this thread then runs under a copy of its own token.
            if unsafe { ImpersonateSelf(SecurityImpersonation) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // Dropped, and so reverted, on every return from here.
            let held = Self;
            let mut token: HANDLE = ptr::null_mut();
            // SAFETY: the pseudo handle of this thread and a valid out-pointer.
            let opened = unsafe {
                OpenThreadToken(
                    GetCurrentThread(),
                    TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                    1,
                    &raw mut token,
                )
            };
            if opened == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut changed = Ok(());
            for right in [BACKUP, RESTORE] {
                let off = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: LUID {
                            LowPart: right,
                            HighPart: 0,
                        },
                        Attributes: 0,
                    }],
                };
                // SAFETY: an open token and a valid list of one; no previous state is asked for. A
                // right the token does not have is no error.
                let set = unsafe {
                    AdjustTokenPrivileges(
                        token,
                        0,
                        &raw const off,
                        0,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    )
                };
                if set == 0 {
                    changed = Err(io::Error::last_os_error());
                }
            }
            // SAFETY: the handle opened above, closed once.
            unsafe { CloseHandle(token) };
            changed.map(|()| held)
        }
    }

    impl Drop for HeldToAccessLists {
        fn drop(&mut self) {
            // SAFETY: no arguments; ends what `ImpersonateSelf` began on this thread.
            unsafe { RevertToSelf() };
        }
    }

    /// A folder `Packages\<name>` and a folder beside it, removed however the test ends.
    struct HalfMade {
        name: String,
        root: PathBuf,
        outside: PathBuf,
    }

    impl Drop for HalfMade {
        fn drop(&mut self) {
            reopen_profile_folders(&self.name);
            let _ = delete_profile(&self.name);
            let _ = fs::remove_dir_all(&self.root);
            let _ = fs::remove_dir_all(&self.outside);
        }
    }

    /// The state found on a real computer: the profile's folder there, no record of it in
    /// Windows, and an access list in `AC` that names the package alone.
    #[test]
    fn a_half_made_profile_that_shuts_the_user_out_is_remade() {
        let name = format!("imperium.test.halfmade.{}", process::id());
        let data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        let made = HalfMade {
            root: data.join("Packages").join(&name),
            outside: std::env::temp_dir().join(&name),
            name,
        };
        let ac = made.root.join("AC");
        let temp = ac.join("Temp");
        fs::create_dir_all(&temp).unwrap();
        fs::write(temp.join("left"), "old").unwrap();
        fs::create_dir_all(&made.outside).unwrap();
        fs::write(made.outside.join("kept"), "kept").unwrap();
        // A link out of the profile: neither its target's access list nor its files change.
        let link = process::Command::new("cmd")
            .raw_arg(format!(
                r#"/D /C mklink /J "{}" "{}""#,
                ac.join("out").display(),
                made.outside.display()
            ))
            .output()
            .unwrap();
        assert!(link.status.success(), "{link:?}");
        let outside_access = access_of(&made.outside).unwrap();
        let package = profile_sid(&made.name).unwrap().to_text().unwrap();
        let shut = format!("D:P(A;OICI;FA;;;{package})");
        set_protected_alone(&temp, &shut).unwrap();
        set_protected_alone(&ac, &shut).unwrap();
        let _held = HeldToAccessLists::new().unwrap();
        assert!(fs::read_dir(&ac).is_err());

        let (_, folder) = make_profile_with_folder(&made.name, "Imperium test").unwrap();

        assert!(folder.is_dir());
        assert!(!temp.join("left").exists());
        assert_eq!(access_of(&made.outside).unwrap(), outside_access);
        assert_eq!(
            fs::read_to_string(made.outside.join("kept")).unwrap(),
            "kept"
        );
        delete_profile(&made.name).unwrap();
    }

    fn closing() -> Closing {
        Closing {
            package: "S-1-15-2-11-22".to_owned(),
            user: "S-1-5-21-1-2-3-1001".to_owned(),
        }
    }

    #[test]
    fn the_workers_container_entries_are_found_and_dropped() {
        let closing = closing();
        let current = "D:AI(A;;FA;;;SY)(A;OICIID;0x1200a9;;;S-1-15-2-11-22)(A;OICIID;FA;;;BA)\
                       (A;ID;0x1200a9;;;AC)(A;OICIIOID;GA;;;CO)(D;OICIID;FA;;;AC)";
        assert!(closing.opens(current));
        assert!(!is_protected(current));
        let closed = closing.closed(current);
        assert_eq!(
            closed,
            "D:P(A;;FA;;;SY)(A;OICI;FA;;;BA)(A;OICIIO;GA;;;CO)(D;OICI;FA;;;AC)"
        );
        assert!(!closing.opens(&closed));
        assert!(is_protected(&closed));
        assert!(is_protected("D:PAI(A;;FA;;;SY)S:(ML;OICI;NWNR;;;ME)"));
        assert!(closing.opens("D:(A;;FR;;;S-1-15-2-1)"));
        assert!(closing.opens("D:(A;;FR;;;S-1-15-2-2)"));
        assert!(!closing.opens("D:(A;;FA;;;S-1-5-21-1-2-3-1001)"));
        // No access list part at all is no access control, not a closed file.
        assert!(closing.opens(""));
        // An access list with no entry closes the file to everyone.
        assert!(!closing.opens("D:"));
    }

    #[test]
    fn a_closed_folder_is_finished_only_with_its_own_entry() {
        let closing = closing();
        let closed = closing.closed("D:AI(A;OICIID;FA;;;SY)");
        assert_eq!(closed, "D:P(A;OICI;FA;;;SY)");
        assert!(!closing.is_finished(&closed));
        let finished = closing.finished(&closed);
        assert_eq!(finished, "D:P(D;;FA;;;S-1-15-2-11-22)(A;OICI;FA;;;SY)");
        assert!(closing.is_finished(&finished));
        // Closing it again drops the record, and finishing it again does not repeat it.
        assert_eq!(closing.closed(&finished), closed);
        assert_eq!(closing.finished(&finished), finished);
        // Opened or unprotected since, or another entry: not finished.
        assert!(!closing.is_finished(&format!("{finished}(A;;FR;;;AC)")));
        assert!(!closing.is_finished("D:AI(D;;FA;;;S-1-15-2-11-22)(A;OICI;FA;;;SY)"));
        assert!(!closing.is_finished("D:P(D;;FA;;;S-1-15-2-99-88)(A;OICI;FA;;;SY)"));
        assert!(!closing.is_finished("D:P(D;OICI;FA;;;S-1-15-2-11-22)(A;OICI;FA;;;SY)"));
    }

    #[test]
    fn another_containers_grant_survives() {
        // The CAS container's read and execute on its runtime folder, and a
        // capability SID: neither reaches the worker's container.
        let closing = closing();
        let current = "D:AI(A;OICIID;FA;;;SY)(A;OICI;0x1200a9;;;S-1-15-2-99-88)\
                       (A;OICIID;FR;;;S-1-15-3-1024-5)";
        assert!(!closing.opens(current));
        assert_eq!(
            closing.closed(current),
            "D:P(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;S-1-15-2-99-88)(A;OICI;FR;;;S-1-15-3-1024-5)"
        );
    }

    #[test]
    fn no_access_list_is_open_and_is_never_closed_to_nobody() {
        let closing = closing();
        assert!(closing.opens("D:NO_ACCESS_CONTROL"));
        let owners = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)\
                      (A;OICI;FA;;;S-1-5-21-1-2-3-1001)";
        assert_eq!(closing.closed("D:NO_ACCESS_CONTROL"), owners);
        assert_eq!(closing.closed("D:(A;;FA;;;AC)"), owners);
        assert_eq!(closing.closed(""), owners);
        // Only deny entries left: the owners are added after them.
        let denies = "D:AI(D;OICIID;FA;;;S-1-5-21-9-9-9-500)(A;OICIID;FA;;;AC)";
        let closed = closing.closed(denies);
        assert_eq!(
            closed,
            "D:P(D;OICI;FA;;;S-1-5-21-9-9-9-500)(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)\
             (A;OICI;FA;;;BA)(A;OICI;FA;;;S-1-5-21-1-2-3-1001)"
        );
        assert!(!closing.opens(&closed));
    }

    /// Runs [`folder_or_remade`] over the answers `found`, in order, and records the calls.
    fn remade(found: [Result<u8, i32>; 2], created: bool) -> (Result<u8, i32>, Vec<&'static str>) {
        let calls = RefCell::new(Vec::new());
        let answers = RefCell::new(found.into_iter());
        let result = folder_or_remade(
            || {
                calls.borrow_mut().push("folder");
                let next = answers.borrow_mut().next().unwrap();
                next.map_err(io::Error::from_raw_os_error)
            },
            || calls.borrow_mut().push("delete"),
            || {
                calls.borrow_mut().push("create");
                if created {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(5))
                }
            },
        );
        (
            result.map_err(|error| error.raw_os_error().unwrap()),
            calls.into_inner(),
        )
    }

    #[test]
    fn a_profile_with_no_folder_is_deleted_and_made_again() {
        let (found, calls) = remade([Err(NO_SUCH_PROFILE), Ok(7)], true);
        assert_eq!(found, Ok(7));
        assert_eq!(calls, ["folder", "delete", "create", "folder"]);
    }

    #[test]
    fn a_profile_that_has_its_folder_or_fails_otherwise_is_never_deleted() {
        assert_eq!(remade([Ok(7), Ok(8)], true), (Ok(7), vec!["folder"]));
        // Access denied, and the plain Windows code for a missing file, are not this state.
        for code in [0x8007_0005_u32.cast_signed(), 2] {
            assert_eq!(
                remade([Err(code), Ok(8)], true),
                (Err(code), vec!["folder"])
            );
        }
    }

    #[test]
    fn a_failed_remake_says_what_windows_answered() {
        let lost = io::Error::from_raw_os_error(NO_SUCH_PROFILE);
        let deleted = 0x8007_0005_u32.cast_signed();
        let exists = 0x8007_00b7_u32.cast_signed();
        let message = remake_failed(&lost, deleted, exists).to_string();
        assert!(message.starts_with(&lost.to_string()), "{message}");
        assert!(message.contains("DeleteAppContainerProfile returned 0x80070005"));
        assert!(message.contains("CreateAppContainerProfile 0x800700b7"));
    }

    #[test]
    fn a_profile_that_cannot_be_made_again_still_fails() {
        assert_eq!(
            remade([Err(NO_SUCH_PROFILE), Ok(7)], false),
            (Err(5), vec!["folder", "delete", "create"])
        );
        let (found, calls) = remade([Err(NO_SUCH_PROFILE), Err(NO_SUCH_PROFILE)], true);
        assert_eq!(found, Err(NO_SUCH_PROFILE));
        assert_eq!(calls, ["folder", "delete", "create", "folder"]);
    }
}
