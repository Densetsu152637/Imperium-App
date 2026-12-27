//! The `NO_READ_UP` labels on the daemon's folders.
//!
//! The worker runs at Low integrity. A Low process may read any file whose mandatory label does
//! not forbid it, and Windows gives files no label by default (an implicit Medium `NO_WRITE_UP`),
//! so without this an escaped worker could read the endpoint file and its token, the secret
//! store, journals, memory and the MCP servers' plaintext settings. [`apply`] sets one inheritable
//! Medium `NO_READ_UP` label (object and container inherit) on each folder it is given (the data
//! folder, the config folder and the environments' working folders), so everything in them,
//! including files created or renamed into them later, is unreadable to a Low process.
//!
//! The worker runs in an AppContainer too, and the label alone does not stop an
//! AppContainer process: at Low it read files under the Medium `NO_READ_UP` label whose access
//! list granted its package SID (seen in CI; a plain Low process was refused the same files). So
//! each folder's access list is also closed to the worker's container
//! ([`appcontainer::close_to_containers`]): protected from what the folders above it pass down,
//! with no allow entry for `ALL APPLICATION PACKAGES`, `ALL RESTRICTED APPLICATION PACKAGES` or
//! the worker's package SID, so files created later inherit no entry that lets the worker in,
//! whatever the folders above grant. Another container's grant (the CAS container's on its
//! runtime folder) is kept: it does not reach the worker.
//!
//! When they are set, Windows propagates them to what the folder holds, and every file and folder
//! in it is then read back: one without the label or whose access list still lets the worker's
//! container in (an entry of its own, or one the user may not change) fails the whole call, naming
//! its path, and code mode is unavailable until it is fixed ([`status`]). Only when all of them
//! passed does the folder's own access list get an entry that says so
//! ([`appcontainer::finish_closing`]). A folder with that entry is left alone, so a normal start
//! costs two reads per folder; one without it is set and read back again, so neither a failed call
//! nor a daemon that ended halfway is taken for a finished one at the next start. The fast path
//! reads only the folder itself, so an entry added to a file inside it later (by hand, say) is not
//! noticed until the folder is set again. While a call is under way
//! ([`begin`]), code mode is unavailable too, so no worker starts while a moved root is being
//! labelled.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    ptr,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        ACL,
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        },
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorSacl, LABEL_SECURITY_INFORMATION,
        OBJECT_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    },
};

use super::{Descriptor, appcontainer, wide};

/// Medium integrity, `NO_READ_UP` and `NO_WRITE_UP`, inherited by files and folders.
pub const NO_READ_UP_LABEL: &str = "S:(ML;OICI;NWNR;;;ME)";

/// What [`apply`] did to one folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Labelled {
    /// An earlier call finished the folder (label, closed access list, everything in it checked);
    /// nothing was written.
    Already,
    /// The label and the closed access list were set and found on everything the folder holds.
    Set,
}

/// What every labelling call so far came to.
#[derive(Debug)]
struct Outcomes {
    /// `None` before the first [`apply`]; the first failure stays.
    result: Option<Result<(), String>>,
    /// The folders whose labelling panicked, with the reason, until an [`apply`] finishes them.
    interrupted: BTreeMap<PathBuf, String>,
}

impl Outcomes {
    const fn new() -> Self {
        Self {
            result: None,
            interrupted: BTreeMap::new(),
        }
    }

    fn succeeded(&mut self, folders: &[PathBuf]) {
        for folder in folders {
            self.interrupted.remove(folder);
        }
        // A failure stays recorded: the folder it names is still unlabelled.
        if !matches!(self.result, Some(Err(_))) {
            self.result = Some(Ok(()));
        }
    }

    fn failed(&mut self, reason: String) {
        if !matches!(self.result, Some(Err(_))) {
            self.result = Some(Err(reason));
        }
    }

    fn interrupted(&mut self, folders: &[PathBuf], reason: &str) {
        for folder in folders {
            self.interrupted.insert(folder.clone(), reason.to_owned());
        }
    }

    fn status(&self) -> Result<(), String> {
        if let Some(Err(reason)) = &self.result {
            return Err(reason.clone());
        }
        if let Some((folder, reason)) = self.interrupted.first_key_value() {
            return Err(format!(
                "labelling {} did not finish: {reason}",
                folder.display()
            ));
        }
        self.result
            .clone()
            .unwrap_or_else(|| Err("the daemon has not labelled its folders yet".to_owned()))
    }
}

/// The outcome of every labelling call in this process.
static STATUS: Mutex<Outcomes> = Mutex::new(Outcomes::new());

/// How many labelling calls are under way ([`begin`]).
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// A labelling call under way: until it is dropped, [`status`] reports code mode unavailable.
#[derive(Debug)]
pub struct Pending(());

impl Drop for Pending {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Marks a labelling call as under way, before it starts (the caller holds the guard while it
/// runs [`apply`], on another thread if it likes), so no worker starts in between.
#[must_use]
pub fn begin() -> Pending {
    PENDING.fetch_add(1, Ordering::SeqCst);
    Pending(())
}

/// Whether a labelling call is under way, so a starting program should wait for it.
#[must_use]
pub fn pending() -> bool {
    PENDING.load(Ordering::SeqCst) != 0
}

/// Whether the daemon's folders carry their labels, so a worker may start. An error is the reason
/// code mode is unavailable; it names the path that could not be labelled.
pub fn status() -> Result<(), String> {
    if PENDING.load(Ordering::SeqCst) != 0 {
        return Err("the daemon is labelling its folders".to_owned());
    }
    outcomes().status()
}

/// Labels each folder (made first if it does not exist) and records the outcome for
/// [`status`]. A failure stays recorded until the daemon restarts, even if a later call
/// succeeds for other folders.
///
/// A folder that kept changing while it was checked is left unmarked. It counts as passed for
/// this start and is checked again at the next one. The closed access list, not the label, is
/// what stops the worker.
pub fn apply(folders: &[PathBuf]) -> Result<Vec<(PathBuf, Labelled)>, String> {
    let result = appcontainer::Closing::current().and_then(|closing| {
        folders
            .iter()
            .map(|folder| label_folder(folder, &closing).map(|done| (folder.clone(), done)))
            .collect::<Result<Vec<_>, String>>()
    });
    match &result {
        Ok(_) => outcomes().succeeded(folders),
        Err(reason) => outcomes().failed(reason.clone()),
    }
    result
}

/// Records that folders which need their labels could not be given them because [`apply`] never
/// ran (its thread did not start, say), so an earlier success for other folders does not stand
/// for them. As a failure of [`apply`], it stays recorded until the daemon restarts.
pub fn record_failure(reason: String) {
    outcomes().failed(reason);
}

/// Records that labelling `folders` panicked, so nobody knows which of them carry their labels
/// and an earlier success does not stand for them. Unlike a failure of [`apply`], this ends when
/// later calls of [`apply`] succeed for every one of `folders`; a success for other folders says
/// nothing about these.
pub fn record_panic(folders: &[PathBuf], reason: &str) {
    outcomes().interrupted(folders, reason);
}

fn outcomes() -> MutexGuard<'static, Outcomes> {
    STATUS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn label_folder(folder: &Path, closing: &appcontainer::Closing) -> Result<Labelled, String> {
    std::fs::create_dir_all(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    let folder = &resolved(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    let current = label_of(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    let access = access_of(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    if carries(&current, true) && closing.is_finished(&access) {
        return Ok(Labelled::Already);
    }
    // The access list first: that drops the entry of an earlier finished call. A folder that still
    // had it when its label came back would look finished before it is checked.
    let close = appcontainer::close_to_containers(folder, &access, closing);
    if closing.has_finished_entry(&access) {
        close.clone()?;
    }
    let set = set_label(folder, NO_READ_UP_LABEL)
        .map_err(|err| format!("cannot label {}: {err}", folder.display()));
    // Whatever the calls said, find the first path that is not covered: that is the one to name.
    let settled = verify(folder, closing)?;
    set?;
    close?;
    if settled {
        let access = access_of(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
        appcontainer::finish_closing(folder, &access, closing)?;
    }
    Ok(Labelled::Set)
}

/// The folder itself: where a link leads when `folder` is one (a data folder moved to another
/// drive, say). [`verify`] does not follow links, so it would check nothing behind it.
fn resolved(folder: &Path) -> io::Result<PathBuf> {
    if std::fs::symlink_metadata(folder)?.file_type().is_symlink() {
        std::fs::canonicalize(folder)
    } else {
        Ok(folder.to_path_buf())
    }
}

/// Checks every file and folder under `root` (links in it are not followed) carries the label and
/// is closed to the worker's container.
///
/// The daemon goes on writing while it labels. A file written before the folder had its label and
/// renamed while the label was passed down is missed by that and keeps no label, so one found
/// with none is labelled here; it is reported when it still does not carry the label. An entry
/// that is gone by the time it is read was renamed or removed: after such a walk, or one that had
/// to label something, the folder is walked again for the new names, at most [`WALKS`] times.
///
/// Returns whether a walk met no change. When none did, what was read is covered but the folder
/// must not be marked finished, so the next run checks it again.
fn verify(root: &Path, closing: &appcontainer::Closing) -> Result<bool, String> {
    for _ in 0..WALKS {
        if !walk(root, closing)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// How often [`verify`] walks a folder that changes under it.
const WALKS: usize = 3;

/// One walk of [`verify`]; whether it met something that calls for another.
fn walk(root: &Path, closing: &appcontainer::Closing) -> Result<bool, String> {
    let mut changed = false;
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        // Only what the folder holds may vanish; the folder itself must be there.
        let gone = |err: &io::Error| path != root && err.kind() == io::ErrorKind::NotFound;
        let unread = |err: io::Error| format!("cannot read the label of {}: {err}", path.display());
        let mut label = match label_of(&path) {
            Ok(label) => label,
            Err(err) if gone(&err) => {
                changed = true;
                continue;
            }
            Err(err) => return Err(unread(err)),
        };
        // No label at all, not one of its own that is too weak or closed to inheritance.
        if label.is_empty() && path != root {
            // A failure shows in the label read back.
            let _ = set_label(&path, NO_READ_UP_LABEL);
            changed = true;
            label = match label_of(&path) {
                Ok(label) => label,
                Err(err) if gone(&err) => continue,
                Err(err) => return Err(unread(err)),
            };
        }
        if !carries(&label, path == root) {
            return Err(format!(
                "{} does not take the daemon's NO_READ_UP label ({label}); code mode needs \
                 every file in the daemon's folders to be labelled, so it is unavailable until \
                 that file can be relabelled or is removed",
                path.display()
            ));
        }
        let access = match access_of(&path) {
            Ok(access) => access,
            Err(err) if gone(&err) => {
                changed = true;
                continue;
            }
            Err(err) => {
                return Err(format!(
                    "cannot read the access list of {}: {err}",
                    path.display()
                ));
            }
        };
        if closing.opens(&access) || (path == root && !appcontainer::is_protected(&access)) {
            return Err(format!(
                "{} lets the worker's AppContainer in ({access}); code mode needs every file in \
                 the daemon's folders closed to it, so it is unavailable until that entry is \
                 removed or the file is",
                path.display()
            ));
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if gone(&err) => {
                changed = true;
                continue;
            }
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            let entries = match std::fs::read_dir(&path) {
                Ok(entries) => entries,
                Err(err) if gone(&err) => {
                    changed = true;
                    continue;
                }
                Err(err) => return Err(format!("cannot list {}: {err}", path.display())),
            };
            for entry in entries {
                let entry =
                    entry.map_err(|err| format!("cannot list {}: {err}", path.display()))?;
                if !entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
                    pending.push(entry.path());
                }
            }
        }
    }
    Ok(changed)
}

/// Whether the SDDL label part `sddl` holds a mandatory label of at least Medium, effective on the
/// object itself, that forbids reading up; `container` also requires it to be inheritable by files
/// and folders.
pub fn carries(sddl: &str, container: bool) -> bool {
    let Some(sacl) = sddl.split("S:").nth(1) else {
        return false;
    };
    sacl.split('(').skip(1).any(|ace| {
        let fields: Vec<&str> = ace.trim_end_matches(')').split(';').collect();
        let [kind, flags, rights, _, _, sid, ..] = fields.as_slice() else {
            return false;
        };
        // Two letters a flag: `IOID` holds no `OI`.
        let has = |flag: &str| {
            flags
                .as_bytes()
                .chunks(2)
                .any(|code| code == flag.as_bytes())
        };
        *kind == "ML"
            && !has("IO")
            && rights.contains("NR")
            && matches!(
                *sid,
                "ME" | "HI" | "SI" | "S-1-16-8192" | "S-1-16-12288" | "S-1-16-16384"
            )
            && (!container || (has("OI") && has("CI")))
    })
}

/// The label part of `path`'s security descriptor, as SDDL (`S:(ML;...)`, or empty without one).
pub fn label_of(path: &Path) -> io::Result<String> {
    sddl_of(path, LABEL_SECURITY_INFORMATION)
}

/// The access list part of `path`'s security descriptor, as SDDL (`D:...`).
pub fn access_of(path: &Path) -> io::Result<String> {
    sddl_of(path, DACL_SECURITY_INFORMATION)
}

/// The `part` of `path`'s security descriptor, as SDDL.
fn sddl_of(path: &Path, part: OBJECT_SECURITY_INFORMATION) -> io::Result<String> {
    let name = wide(path);
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `name` is NUL-terminated; only the descriptor is asked for, into a valid
    // out-pointer; the other out-pointers are optional.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            part,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let mut text: *mut u16 = ptr::null_mut();
    let mut len = 0_u32;
    // SAFETY: `descriptor` came from the call above; `text` and `len` are valid out-pointers.
    let converted = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            part,
            &raw mut text,
            &raw mut len,
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: allocated by GetNamedSecurityInfoW with LocalAlloc, freed once.
    unsafe { LocalFree(descriptor) };
    if converted == 0 {
        return Err(error);
    }
    // SAFETY: `text` holds `len` UTF-16 units (with its NUL) from LocalAlloc, read then freed.
    let sddl = unsafe {
        let units = std::slice::from_raw_parts(text, len as usize);
        let sddl = String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .to_owned();
        LocalFree(text.cast());
        sddl
    };
    Ok(sddl)
}

/// Sets the mandatory label of `path` to the label in `sddl` (`S:(ML;...)`). On a folder,
/// Windows propagates an inheritable label to what it holds.
pub fn set_label(path: &Path, sddl: &str) -> io::Result<()> {
    let descriptor = Descriptor::from_sddl(sddl)?;
    let mut present = 0;
    let mut defaulted = 0;
    let mut sacl: *mut ACL = ptr::null_mut();
    // SAFETY: the descriptor is valid; all out-pointers are valid.
    if unsafe {
        GetSecurityDescriptorSacl(
            descriptor.as_ptr(),
            &raw mut present,
            &raw mut sacl,
            &raw mut defaulted,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let name = wide(path);
    // SAFETY: `name` is NUL-terminated; `sacl` points into `descriptor`, alive for the call;
    // only the label is set.
    let status = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
            sacl,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
    };

    use super::{Labelled, Outcomes, appcontainer, carries, label_folder, label_of};

    #[test]
    fn a_panic_counts_until_every_folder_it_left_is_labelled() {
        let [data, before, after] = ["data", "before", "after"].map(PathBuf::from);
        let mut outcomes = Outcomes::new();
        outcomes.succeeded(&[data.clone(), before.clone()]);
        assert_eq!(outcomes.status(), Ok(()));

        outcomes.interrupted(&[data.clone(), after.clone()], "it panicked");
        assert!(outcomes.status().unwrap_err().contains("it panicked"));

        // A success for other folders does not stand for the one that is left.
        outcomes.succeeded(&[data.clone(), before]);
        let reason = outcomes.status().unwrap_err();
        assert!(reason.contains("after"), "{reason}");

        outcomes.succeeded(&[data, after]);
        assert_eq!(outcomes.status(), Ok(()));
    }

    #[test]
    fn a_failure_outlives_a_panic_that_was_made_good() {
        let folders = [PathBuf::from("data")];
        let mut outcomes = Outcomes::new();
        outcomes.failed("cannot label data".to_owned());
        outcomes.interrupted(&folders, "it panicked");
        outcomes.succeeded(&folders);
        assert_eq!(outcomes.status(), Err("cannot label data".to_owned()));
    }

    #[test]
    fn the_label_is_recognised_in_its_sddl_forms() {
        assert!(carries("S:(ML;OICI;NWNR;;;ME)", true));
        assert!(carries("S:(ML;OICIID;NWNR;;;ME)", true));
        assert!(carries("S:(ML;ID;NWNR;;;ME)", false));
        assert!(carries("S:AI(ML;OICIID;NRNW;;;S-1-16-8192)", true));
        // Not inheritable, not read-up, too low, or no label at all.
        assert!(!carries("S:(ML;;NWNR;;;ME)", true));
        assert!(!carries("S:(ML;OICI;NW;;;ME)", true));
        assert!(!carries("S:(ML;OICI;NWNR;;;LW)", true));
        assert!(!carries("", false));
        // Only for what the folder will hold, not for the object itself.
        assert!(!carries("S:(ML;OICIIO;NWNR;;;ME)", true));
        assert!(!carries("S:(ML;OICIIO;NWNR;;;ME)", false));
        // Inherited by folders only: `IOID` spells no `OI`.
        assert!(!carries("S:(ML;CIIOID;NWNR;;;ME)", true));
        assert!(!carries("S:(ML;CI;NWNR;;;ME)", true));
    }

    /// A restarted daemon knows nothing of the failure, and the folder itself is labelled and
    /// closed by then: it must be checked again, not taken for done.
    #[test]
    fn a_folder_that_failed_its_check_fails_again_after_a_restart() {
        let closing = appcontainer::Closing::current().unwrap();
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let open = data.join("open.json");
        std::fs::write(&open, "secret").unwrap();
        // An entry of the file's own, which closing the folder does not take away.
        appcontainer::grant_read_execute(&open, false).unwrap();

        for start in 1..=2 {
            let reason = label_folder(&data, &closing).unwrap_err();
            assert!(reason.contains("open.json"), "start {start}: {reason}");
        }
        std::fs::remove_file(&open).unwrap();
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Already));
    }

    /// A folder closed but never checked (an earlier release's, or a daemon that ended halfway)
    /// is checked; so is a finished one that was opened again.
    #[test]
    fn a_folder_without_the_finished_entry_is_checked_again() {
        let closing = appcontainer::Closing::current().unwrap();
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));
        let finished = super::access_of(&data).unwrap();
        assert!(closing.is_finished(&finished), "{finished}");

        appcontainer::close_to_containers(&data, &finished, &closing).unwrap();
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));

        appcontainer::grant_read_execute(&data, true).unwrap();
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Already));
    }

    /// The daemon's folder may be a junction (moved to another drive): what is behind it is
    /// labelled and checked, not only the link.
    #[test]
    fn a_folder_that_is_a_junction_is_checked_behind_it() {
        let closing = appcontainer::Closing::current().unwrap();
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let held = target.join("held.json");
        std::fs::write(&held, "secret").unwrap();
        appcontainer::grant_read_execute(&held, false).unwrap();
        let link = root.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");

        let reason = label_folder(&link, &closing).unwrap_err();
        assert!(reason.contains("held.json"), "{reason}");
        std::fs::remove_file(&held).unwrap();
        std::fs::write(&held, "secret").unwrap();
        assert_eq!(label_folder(&link, &closing), Ok(Labelled::Set));
        assert!(carries(&label_of(&held).unwrap(), false));
    }

    /// A file written before its folder was labelled keeps no label when it is renamed, so the
    /// walk can meet one that the label's propagation missed: it is labelled, not reported.
    #[test]
    fn a_file_the_propagation_missed_is_labelled() {
        let closing = appcontainer::Closing::current().unwrap();
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let outside = root.path().join("record.tmp");
        std::fs::write(&outside, "secret").unwrap();
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));
        let record = data.join("record.sent.json");
        std::fs::rename(&outside, &record).unwrap();
        assert!(!carries(&label_of(&record).unwrap(), false));

        assert_eq!(super::verify(&data, &closing), Ok(true));
        assert!(carries(&label_of(&record).unwrap(), false));
    }

    /// The daemon writes records (a temporary file, renamed over the record) while its folders
    /// are labelled: labelling succeeds and every record carries the label.
    #[test]
    fn a_record_written_while_the_folder_is_labelled_carries_the_label() {
        let closing = appcontainer::Closing::current().unwrap();
        for round in 0..20 {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("data");
            let sessions = data.join("sessions");
            std::fs::create_dir_all(&sessions).unwrap();
            for held in 0..50 {
                std::fs::write(sessions.join(format!("{held}.jsonl")), "secret").unwrap();
            }
            let stop = AtomicBool::new(false);
            let started = AtomicBool::new(false);
            let labelled = std::thread::scope(|scope| {
                for writer in 0..4 {
                    let (stop, started, sessions) = (&stop, &started, &sessions);
                    scope.spawn(move || {
                        for n in 0.. {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            let name = format!("w{writer}-{}", n % 40);
                            let temporary = sessions.join(format!("{name}.sent.tmp"));
                            // A write or rename may meet the walk's open handle; the daemon's
                            // next send writes again.
                            if std::fs::write(&temporary, "secret").is_ok() {
                                let record = sessions.join(format!("{name}.sent.json"));
                                let _ = std::fs::rename(&temporary, record);
                            }
                            started.store(true, Ordering::SeqCst);
                        }
                    });
                }
                while !started.load(Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                let labelled = label_folder(&data, &closing);
                stop.store(true, Ordering::SeqCst);
                labelled
            });
            assert_eq!(labelled, Ok(Labelled::Set), "round {round}");
            for entry in std::fs::read_dir(&sessions).unwrap() {
                let path = entry.unwrap().path();
                let label = label_of(&path).unwrap();
                assert!(carries(&label, false), "{}: {label}", path.display());
            }
        }
    }
}
