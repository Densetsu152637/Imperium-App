//! `files.write`: the user's saves.
//!
//! A save opens its target in the judged order ([`judge::open`]) under the lock every writer of
//! the daemon takes (`imperium_tools::file_locks`), and writes only when the file is still the
//! one the text was based on: the same identity and the same bytes. What is judged and what is
//! written is reached through handles, never by a path a second time:
//!
//! - **A new file** is made in the held folder with `O_EXCL`, so a name taken meanwhile, a link
//!   included, is a conflict.
//! - **An existing file is replaced whole.** A new file beside it gets the bytes and what the old
//!   one had besides them, is flushed, and is renamed over it through the held folder: a crash or
//!   a full disk leaves the old file or the new one. Kept are, on Linux, the group, the extended
//!   attributes (POSIX ACLs and the SELinux label are among them) and the mode; on macOS those,
//!   the access list, the file flags and the creation time; on Windows the group, the access list,
//!   the integrity label, the named streams, the attributes and the creation time.
//! - **It is written in place**, and the result says so, when a new file would not be the same
//!   file: it has another owner, a group or attribute that cannot be kept, or a state a new file
//!   does not have (compressed, sparse, encrypted). So it is where a file system does not replace
//!   a file in one step (FAT, exFAT and network shares on Windows; FAT, exFAT and SMB on macOS),
//!   and on Windows when another program goes on holding the file without sharing it for deleting.
//!   The write goes to the file that was judged, whatever its name leads to by then. A crash
//!   during it can leave the file part old and part new.
//!
//! On Windows the rename is tried with POSIX semantics, then the older way, and then the file is
//! written in place; each only when the one before is not supported.
//!
//! Just before either, the bytes are compared again (the save may have waited for another program
//! or for the disk since), the held folder is judged again where it is now, and the name must
//! still be the file that was compared. A program outside the daemon that writes between that
//! comparison and the end of the write or the rename loses its write: that window is not closed.

use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cap_std::fs::{Dir, File, OpenOptions};
use imperium_protocol::methods::{
    FileContent, FileEncoding, FileNeeds, FilesWriteBase, FilesWriteConflict, FilesWriteParams,
    FilesWriteResult,
};
use imperium_tools::file_locks::{self, LockKey, hooks};
use sha2::{Digest, Sha256};

use super::judge::{self, Context, Opened, Verdict};
use super::{FilesError, MAX_EDITABLE, SessionFiles, names, open, read};
use crate::state::DaemonState;

/// How long a save waits for the file's lock.
const LOCK_WAIT: Duration = Duration::from_secs(5);
/// How often a save starts again when its file is found in another place under the lock.
const LOCK_ATTEMPTS: usize = 3;
/// A temporary file older than this was left by a crash.
const LEFTOVER_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Most entries of a folder looked through for leftovers.
const SWEEP_ENTRIES: usize = 20_000;
/// How long a file another program holds is waited for, try by try (a virus scanner holds a new
/// file for a moment).
#[cfg(windows)]
const HELD_WAITS: [Duration; 5] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
];

const TOO_LARGE: &str = "the text is over 4 MiB, the most a save writes";

/// What a save writes, checked for everything that can be checked before the disk is touched.
#[derive(Debug)]
struct Save {
    path: String,
    bytes: Vec<u8>,
    /// `None` makes a new file.
    base: Option<FilesWriteBase>,
    confirmed: Vec<FileNeeds>,
}

impl DaemonState {
    /// `files.write`: saves `params.text` when the file is still the one it was based on.
    ///
    /// # Errors
    /// [`FilesError::Conflict`] when it is not, [`FilesError::Refused`] or [`FilesError::Needs`]
    /// for a guarded file, [`FilesError::Busy`] when something else held it for too long,
    /// [`FilesError::SavesOff`] while `files.write_enabled` is off. Nothing was written then.
    pub async fn files_write(
        &self,
        params: FilesWriteParams,
    ) -> Result<FilesWriteResult, FilesError> {
        if !self.settings().files.write_enabled {
            return Err(FilesError::SavesOff);
        }
        let files = self.session_files(&params.session_id)?;
        let root = params.root;
        let save = Arc::new(Save::checked(params)?);
        self.record_daemon_folders();
        let deadline = Instant::now() + LOCK_WAIT;
        for _ in 0..LOCK_ATTEMPTS {
            let key = {
                let save = Arc::clone(&save);
                self.in_root(&files, root, move |dir, context| {
                    lock_key(&save.open(dir, context)?)
                })
                .await?
            };
            hooks::park("before_save_lock", Path::new(&save.path)).await;
            let wait = deadline.saturating_duration_since(Instant::now());
            let guard = file_locks::lock_within(&key, wait)
                .await
                .map_err(|_| FilesError::Busy)?;
            let save = Arc::clone(&save);
            // The lock goes with the work, so a request that is dropped lets go of the file only
            // once the write it started has ended.
            let saved = self
                .in_root(&files, root, move |dir, context| {
                    let _guard = guard;
                    save.run(dir, context, &key)
                })
                .await?;
            if let Some(saved) = saved {
                return Ok(saved);
            }
        }
        Err(FilesError::Busy)
    }

    /// What `files.write` would ask before saving `path` of root `root`, and the hash of what it
    /// holds now. An edit a language server proposes is classified the same way a save is.
    pub(crate) async fn files_needs(
        &self,
        session_id: &str,
        root: u32,
        path: String,
    ) -> Result<(bool, Option<String>), FilesError> {
        let files = self.session_files(session_id)?;
        self.in_root(&files, root, move |dir, context| {
            let names = names::components(&path)?;
            let mut opened = judge::open(dir, context.root, &names)?;
            let verdict = judge::judge(&opened, context);
            let guarded = verdict.needs.is_some() || verdict.refusal.is_some();
            let hash = match opened.file.as_mut() {
                Some(file) => super::read::hash_of(file)?,
                None => None,
            };
            Ok((guarded, hash))
        })
        .await
    }

    /// Runs `work` on a blocking thread with root `index` of the session and what the judgement
    /// needs.
    async fn in_root<T: Send + 'static>(
        &self,
        files: &Arc<SessionFiles>,
        index: u32,
        work: impl FnOnce(&Dir, &Context<'_>) -> Result<T, FilesError> + Send + 'static,
    ) -> Result<T, FilesError> {
        let service = Arc::clone(&self.files);
        let held = Arc::clone(files);
        let (value, rerecorded) =
            tokio::task::spawn_blocking(move || service.with_root_judged(&held, index, work))
                .await
                .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(value)
    }
}

impl Save {
    fn checked(params: FilesWriteParams) -> Result<Self, FilesError> {
        names::components(&params.path)?;
        let refuse = |why: &str| Err(FilesError::BadSave(why.to_owned()));
        match (&params.base, params.create) {
            (Some(_), true) => return refuse("a new file has no base; send base or create"),
            (None, false) => return refuse("a save needs the base it was made from, or create"),
            _ => {}
        }
        let bytes = encode(&params.text, params.encoding, params.bom)?;
        Ok(Self {
            path: params.path,
            bytes,
            base: params.base,
            confirmed: params.confirmed,
        })
    }

    fn open(&self, dir: &Dir, context: &Context<'_>) -> Result<Opened, FilesError> {
        let names = names::components(&self.path)?;
        judge::open(dir, context.root, &names).map_err(|error| match error {
            FilesError::Missing if self.base.is_some() => deleted(),
            FilesError::Missing => FilesError::BadSave(
                "the new file's folder is not there; folders are not made here".to_owned(),
            ),
            other => other,
        })
    }

    /// The path the barriers of the tests are matched against.
    fn shown(&self, context: &Context<'_>) -> PathBuf {
        context.root.join(&self.path)
    }

    /// The save itself, under the lock of `key`; `None` when the file is now another place's,
    /// which has another lock.
    fn run(
        &self,
        dir: &Dir,
        context: &Context<'_>,
        key: &LockKey,
    ) -> Result<Option<FilesWriteResult>, FilesError> {
        let opened = self.open(dir, context)?;
        if lock_key(&opened)? != *key {
            return Ok(None);
        }
        let verdict = judge::judge(&opened, context);
        self.permit(&verdict)?;
        let saved = match (&self.base, opened.file.is_some()) {
            (Some(_), false) => return Err(deleted()),
            (None, true) => return Err(conflict(&read_now(&opened, &verdict)?)),
            (None, false) => self.create(dir, context, &opened)?,
            (Some(base), true) => self.replace(dir, context, opened, &verdict, base)?,
        };
        Ok(Some(saved))
    }

    /// A refusal stands whatever is confirmed; a guarded file needs its own confirmation.
    fn permit(&self, verdict: &Verdict) -> Result<(), FilesError> {
        if let Some(why) = &verdict.refusal {
            return Err(FilesError::Refused(why.clone()));
        }
        match verdict.needs {
            Some(needs) if !self.confirmed.contains(&needs) => Err(FilesError::Needs(needs)),
            _ => Ok(()),
        }
    }

    fn create(
        &self,
        dir: &Dir,
        context: &Context<'_>,
        opened: &Opened,
    ) -> Result<FilesWriteResult, FilesError> {
        hooks::park_blocking("before_rename", &self.shown(context));
        self.permit(&opened.judge_again(dir, context)?)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = match opened.parent.open_with(&opened.name, &options) {
            Ok(file) => file.into_std(),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(self.conflict_now(dir, context));
            }
            Err(error) => return Err(FilesError::Open(error.to_string())),
        };
        if let Err(error) = file.write_all(&self.bytes).and_then(|()| file.sync_all()) {
            // A part of a file nobody had is not left behind, unless the name is another's now.
            let made = identity_of(&file).ok();
            drop(file);
            if made.is_some() && identity_at(&opened.parent, &opened.name) == made {
                let _ = opened.parent.remove_file(&opened.name);
            }
            return Err(FilesError::Io(error));
        }
        flush_folder(&opened.parent);
        saved(file, &self.bytes, None)
    }

    fn replace(
        &self,
        dir: &Dir,
        context: &Context<'_>,
        mut opened: Opened,
        verdict: &Verdict,
        base: &FilesWriteBase,
    ) -> Result<FilesWriteResult, FilesError> {
        let found = unchanged_since(base, &opened, verdict)?;
        if !found.writable {
            return Err(FilesError::Refused(found.write_refusal.unwrap_or_default()));
        }
        let shown = self.shown(context);
        hooks::park_blocking("after_compare", &shown);
        // Opened before anything is made: a file the user may not write is not replaced either.
        // Closed again, because an open file cannot always be replaced on Windows.
        drop(open_for_writing(&opened)?);
        let staged = stage(&opened, &self.bytes, &shown)?;
        hooks::park_blocking("before_rename", &shown);
        let why = match staged {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            Staged::Beside(beside) => {
                match self.take_the_name(beside, dir, context, &mut opened, verdict, base)? {
                    Ok(file) => {
                        flush_folder(&opened.parent);
                        return saved(file, &self.bytes, None);
                    }
                    Err(why) => why,
                }
            }
            Staged::InPlace(why) => why,
        };
        self.write_in_place(dir, context, &opened, verdict, base, &why)
    }

    /// Whether the judged file may still be changed, asked just before it is: opening it waits for
    /// a program that holds it, which may be writing it, and making the new file waits for the
    /// disk, so what was compared before them proves nothing now.
    fn still_the_same(
        &self,
        dir: &Dir,
        context: &Context<'_>,
        opened: &Opened,
        verdict: &Verdict,
        base: &FilesWriteBase,
    ) -> Result<(), FilesError> {
        unchanged_since(base, opened, verdict)?;
        self.permit(&opened.judge_again(dir, context)?)?;
        if still_named(opened) {
            Ok(())
        } else {
            Err(self.conflict_now(dir, context))
        }
    }

    /// Renames the new file over the judged one; gives it, or why the save goes in place.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn take_the_name(
        &self,
        beside: beside::Beside,
        dir: &Dir,
        context: &Context<'_>,
        opened: &mut Opened,
        verdict: &Verdict,
        base: &FilesWriteBase,
    ) -> Result<Result<std::fs::File, String>, FilesError> {
        self.still_the_same(dir, context, opened, verdict, base)?;
        beside
            .take_the_name_of(opened, &self.shown(context))
            .map(Ok)
    }

    /// Renames the new file over the judged one; gives it, or why the save goes in place. A
    /// program that holds the file is waited for, and everything is checked again before each try.
    #[cfg(windows)]
    fn take_the_name(
        &self,
        beside: beside::Beside,
        dir: &Dir,
        context: &Context<'_>,
        opened: &mut Opened,
        verdict: &Verdict,
        base: &FilesWriteBase,
    ) -> Result<Result<std::fs::File, String>, FilesError> {
        use imperium_ipc::replace::{RenameError, Way};
        let shown = self.shown(context);
        let mut way = Way::Posix;
        let mut waits = HELD_WAITS.into_iter();
        let why = loop {
            self.still_the_same(dir, context, opened, verdict, base)?;
            if way == Way::Plain {
                // This way is refused while anyone has the file open, this save included.
                opened.file = None;
            }
            match beside.take_the_name_of(opened, way, &shown) {
                Ok(()) => return beside.into_file().map(Ok),
                Err(RenameError::Unsupported(_)) if way == Way::Posix => way = Way::Plain,
                Err(RenameError::Unsupported(_)) => {
                    break "its file system does not replace a file in one step".to_owned();
                }
                Err(RenameError::Held(error)) => match waits.next() {
                    Some(wait) => std::thread::sleep(wait),
                    None => {
                        break format!(
                            "another program holds it, or it may not be deleted ({error})"
                        );
                    }
                },
                Err(RenameError::Failed(error)) => {
                    return Err(FilesError::Open(format!(
                        "the file could not be replaced: {error}"
                    )));
                }
            }
            self.open_again(dir, context, opened)?;
        };
        drop(beside);
        self.open_again(dir, context, opened)?;
        Ok(Err(why))
    }

    /// Opens the target again when it was closed for a rename. It is compared with the base before
    /// anything is done to it, as at first.
    #[cfg(windows)]
    fn open_again(
        &self,
        dir: &Dir,
        context: &Context<'_>,
        opened: &mut Opened,
    ) -> Result<(), FilesError> {
        if opened.file.is_none() {
            *opened = self.open(dir, context)?;
        }
        if opened.file.is_none() {
            return Err(deleted());
        }
        Ok(())
    }

    /// Writes the bytes over those of the judged file; the result's note says so, and `why`.
    fn write_in_place(
        &self,
        dir: &Dir,
        context: &Context<'_>,
        opened: &Opened,
        verdict: &Verdict,
        base: &FilesWriteBase,
        why: &str,
    ) -> Result<FilesWriteResult, FilesError> {
        let mut target = open_for_writing(opened)?;
        refuse_doubtful_links(&target)?;
        self.still_the_same(dir, context, opened, verdict, base)?;
        hooks::park_blocking("before_in_place", &self.shown(context));
        write_over(&mut target, &self.bytes).map_err(FilesError::Io)?;
        // The bytes went to the file that was judged. When its name leads elsewhere by now, the
        // user's file is not saved, and saying so is the answer.
        if !still_named(opened) {
            return Err(self.conflict_now(dir, context));
        }
        saved(
            target,
            &self.bytes,
            Some(format!(
                "written in place, not replaced whole: {why}. A crash during such a save can \
                 leave the file part old and part new."
            )),
        )
    }

    /// The conflict a file that changed during the save is answered with, as the file is now.
    fn conflict_now(&self, dir: &Dir, context: &Context<'_>) -> FilesError {
        let found = self.open(dir, context).and_then(|opened| {
            if opened.file.is_none() {
                return Err(deleted());
            }
            read_now(&opened, &judge::judge(&opened, context))
        });
        match found {
            Ok(found) => conflict(&found),
            Err(error) => error,
        }
    }
}

/// The bytes of a save: the text as the file's encoding writes it, after its byte order mark.
fn encode(text: &str, encoding: FileEncoding, bom: bool) -> Result<Vec<u8>, FilesError> {
    let too_large = |bytes: usize| bytes as u64 > MAX_EDITABLE;
    let refuse = |why: &str| Err(FilesError::BadSave(why.to_owned()));
    if too_large(text.len()) {
        return refuse(TOO_LARGE);
    }
    let wide = |mark: [u8; 2], unit: fn(u16) -> [u8; 2]| {
        let mut bytes = Vec::with_capacity(text.len() * 2 + mark.len());
        bytes.extend(mark);
        bytes.extend(text.encode_utf16().flat_map(unit));
        bytes
    };
    let bytes = match (encoding, bom) {
        (FileEncoding::Utf8, false) => text.as_bytes().to_vec(),
        (FileEncoding::Utf8, true) => [&[0xef, 0xbb, 0xbf][..], text.as_bytes()].concat(),
        (FileEncoding::Utf16le, true) => wide([0xff, 0xfe], u16::to_le_bytes),
        (FileEncoding::Utf16be, true) => wide([0xfe, 0xff], u16::to_be_bytes),
        (FileEncoding::Utf16le | FileEncoding::Utf16be, false) => {
            return refuse("UTF-16 is saved only with a byte order mark");
        }
    };
    if too_large(bytes.len()) {
        return refuse(TOO_LARGE);
    }
    Ok(bytes)
}

fn lock_key(opened: &Opened) -> Result<LockKey, FilesError> {
    let Some(file) = &opened.file else {
        return Ok(file_locks::key_of_place(&opened.final_path));
    };
    let file = file.try_clone().map_err(FilesError::Io)?.into_std();
    file_locks::key_of_open(&file).map_err(FilesError::Io)
}

/// The file's bytes as the editable read reports them, from the judged handle.
fn read_now(opened: &Opened, verdict: &Verdict) -> Result<FileContent, FilesError> {
    let mut opened = opened.duplicate()?;
    if let Some(file) = &mut opened.file {
        file.seek(SeekFrom::Start(0)).map_err(FilesError::Io)?;
    }
    read::read_whole(opened, verdict)
}

/// The judged file as it is now, or the conflict when it is not the file and bytes of `base`.
fn unchanged_since(
    base: &FilesWriteBase,
    opened: &Opened,
    verdict: &Verdict,
) -> Result<FileContent, FilesError> {
    let found = read_now(opened, verdict)?;
    if found.hash.as_ref() == Some(&base.hash) && found.file_id.as_ref() == Some(&base.file_id) {
        Ok(found)
    } else {
        Err(conflict(&found))
    }
}

fn conflict(found: &FileContent) -> FilesError {
    FilesError::Conflict(Box::new(FilesWriteConflict {
        deleted: false,
        hash: found.hash.clone(),
        file_id: found.file_id.clone(),
        size: Some(found.size),
        modified_ms: Some(found.modified_ms),
    }))
}

fn deleted() -> FilesError {
    FilesError::Conflict(Box::new(FilesWriteConflict {
        deleted: true,
        ..FilesWriteConflict::default()
    }))
}

fn saved(
    file: std::fs::File,
    bytes: &[u8],
    note: Option<String>,
) -> Result<FilesWriteResult, FilesError> {
    let metadata = File::from_std(file).metadata().map_err(FilesError::Io)?;
    let hash = Sha256::digest(bytes);
    Ok(FilesWriteResult {
        hash: hash.iter().map(|byte| format!("{byte:02x}")).collect(),
        file_id: open::identity_of(&metadata).map_err(FilesError::Io)?,
        size: metadata.len(),
        modified_ms: read::modified_ms(&metadata),
        note,
    })
}

fn identity_of(file: &std::fs::File) -> io::Result<String> {
    open::identity_of(&File::from_std(file.try_clone()?).metadata()?)
}

/// Opens `name` in `parent` without following it when it is a link.
fn open_no_follow(parent: &Dir, name: &str) -> io::Result<File> {
    use cap_std::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options
        .custom_flags((rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW).bits() as i32);
    // FILE_FLAG_OPEN_REPARSE_POINT
    #[cfg(windows)]
    options.custom_flags(0x0020_0000);
    parent.open_with(name, &options)
}

/// The identity of what `name` in `parent` is now, a link itself and not what it leads to.
fn identity_at(parent: &Dir, name: &str) -> Option<String> {
    let metadata = open_no_follow(parent, name).ok()?.metadata().ok()?;
    open::identity_of(&metadata).ok()
}

/// Whether the target's name is still the file that was judged.
fn still_named(opened: &Opened) -> bool {
    opened.meta.as_ref().is_some_and(|meta| {
        identity_at(&opened.parent, &opened.name).as_ref() == Some(&meta.file_id)
    })
}

/// Writes `bytes` over the whole file; the old end is cut off last, so a crash before that
/// leaves the new bytes followed by old ones, never a short file.
fn write_over(file: &mut std::fs::File, bytes: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

/// Makes a new or renamed name in `parent` last through a crash. The save itself is done, so a
/// file system that cannot is only noted.
fn flush_folder(parent: &Dir) {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, openat};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let flushed = openat(parent, ".", flags, Mode::empty())
            .map_err(io::Error::from)
            .and_then(|folder| std::fs::File::from(folder).sync_all());
        if let Err(error) = flushed {
            tracing::debug!(%error, "a saved file's folder could not be flushed");
        }
    }
    #[cfg(not(unix))]
    let _ = parent;
}

fn not_writable(error: &io::Error) -> FilesError {
    if error.kind() == io::ErrorKind::PermissionDenied {
        FilesError::Refused("this file is read-only: you may not write it".to_owned())
    } else {
        FilesError::Open(error.to_string())
    }
}

/// The judged file opened for writing, by its handle.
#[cfg(target_os = "linux")]
fn open_for_writing(opened: &Opened) -> Result<std::fs::File, FilesError> {
    use std::os::fd::{AsFd, AsRawFd};
    let judged = opened.file.as_ref().ok_or(FilesError::Missing)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(format!("/proc/self/fd/{}", judged.as_fd().as_raw_fd()))
        .map_err(|error| not_writable(&error))
}

/// The judged file opened for writing: by its name in the held folder, not followed, and only
/// when that is the file that was judged.
#[cfg(all(unix, not(target_os = "linux")))]
fn open_for_writing(opened: &Opened) -> Result<std::fs::File, FilesError> {
    use cap_std::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options
        .write(true)
        .custom_flags((rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW).bits() as i32);
    let file = opened
        .parent
        .open_with(&opened.name, &options)
        .map_err(|error| not_writable(&error))?
        .into_std();
    let judged = opened.meta.as_ref().map(|meta| &meta.file_id);
    if judged != Some(&identity_of(&file).map_err(FilesError::Io)?) {
        return Err(FilesError::Busy);
    }
    Ok(file)
}

/// The judged file opened for writing, by its handle. A program that holds it without sharing it
/// (a virus scanner does, for a moment) is waited for.
#[cfg(windows)]
fn open_for_writing(opened: &Opened) -> Result<std::fs::File, FilesError> {
    // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
    const HELD: [i32; 2] = [32, 33];
    let judged = opened.file.as_ref().ok_or(FilesError::Missing)?;
    let judged = judged.try_clone().map_err(FilesError::Io)?.into_std();
    let mut waits = HELD_WAITS.into_iter();
    loop {
        let error = match file_locks::reopen_for_write(&judged) {
            Ok(file) => return Ok(file),
            Err(error) => error,
        };
        if !error
            .raw_os_error()
            .is_some_and(|code| HELD.contains(&code))
        {
            return Err(not_writable(&error));
        }
        match waits.next() {
            Some(wait) => std::thread::sleep(wait),
            None => return Err(FilesError::Busy),
        }
    }
}

/// The name of the file system `file` is on, such as `apfs`.
#[cfg(all(unix, not(target_os = "linux")))]
fn file_system(file: &std::fs::File) -> io::Result<String> {
    Ok(rustix::fs::fstatfs(file)?
        .f_fstypename
        .iter()
        .take_while(|letter| **letter != 0)
        .map(|letter| char::from(*letter as u8))
        .collect())
}

/// Network and FUSE file systems may count one link for every file, so the refusal of files with
/// other names cannot be relied on there and nothing is written in place.
#[cfg(unix)]
fn refuse_doubtful_links(file: &std::fs::File) -> Result<(), FilesError> {
    #[cfg(target_os = "linux")]
    let doubtful = {
        let found = rustix::fs::fstatfs(file).map_err(|error| FilesError::Io(error.into()))?;
        // NFS_SUPER_MAGIC, FUSE_SUPER_MAGIC
        matches!(found.f_type as u32, 0x6969 | 0x6573_5546)
    };
    #[cfg(not(target_os = "linux"))]
    let doubtful = {
        let name = file_system(file).map_err(FilesError::Io)?;
        name == "nfs" || name.contains("fuse")
    };
    if doubtful {
        return Err(FilesError::Refused(
            "the file cannot be replaced whole, and on this file system it may have other names \
             that writing in place would change too"
                .to_owned(),
        ));
    }
    Ok(())
}

/// SMB reports the server's own link count, so the refusal holds.
#[cfg(not(unix))]
fn refuse_doubtful_links(_file: &std::fs::File) -> Result<(), FilesError> {
    Ok(())
}

/// How an existing file will get its new bytes.
enum Staged {
    /// They are in a file beside it, ready to take its name.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    Beside(beside::Beside),
    /// They are written over the old ones; why.
    InPlace(String),
}

/// Writes the new bytes beside the target where a whole replacement keeps everything the file
/// had, and otherwise says why the save goes in place. The target is not touched.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn stage(opened: &Opened, bytes: &[u8], shown: &Path) -> Result<Staged, FilesError> {
    sweep_leftovers(&opened.parent);
    let old = opened.file.as_ref().ok_or(FilesError::Missing)?;
    let old = old.try_clone().map_err(FilesError::Io)?.into_std();
    let mut random = [0u8; 8];
    getrandom::fill(&mut random)
        .map_err(|error| FilesError::Open(format!("no random name: {error}")))?;
    let name = leftover_name(&opened.name, u64::from_ne_bytes(random));
    beside::stage(opened, &old, name, bytes, shown)
}

/// Nothing here can carry what a file has over to a new one on this system.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn stage(_opened: &Opened, _bytes: &[u8], _shown: &Path) -> Result<Staged, FilesError> {
    Ok(Staged::InPlace(
        "that is how the file keeps its permissions and attributes on this system".to_owned(),
    ))
}

/// Why a file is not replaced on the file system of this name, which may lose the old file's name
/// in a crash before the new one has it; `None` when it is.
#[cfg(any(target_os = "macos", windows))]
fn no_one_step(file_system: &str) -> Option<String> {
    let replaces = if cfg!(windows) {
        matches!(file_system, "NTFS" | "ReFS")
    } else {
        !matches!(file_system, "exfat" | "msdos" | "smbfs")
    };
    (!replaces).then(|| format!("its file system ({file_system}) may not replace it in one step"))
}

/// The name the target is stored under, whose case the request may spell otherwise.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn stored_name(opened: &Opened) -> &str {
    let stored = opened.final_path.file_name().and_then(|name| name.to_str());
    stored.unwrap_or(&opened.name)
}

/// Why the new file cannot stand for the old one, when it cannot keep what that had.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn not_kept(kept: io::Result<()>) -> Result<Option<String>, FilesError> {
    match kept {
        Ok(()) => Ok(None),
        // A full disk could stop a save in place half way too. (On Linux the same error says only
        // that an attribute is too large for its file system.)
        Err(error)
            if !cfg!(target_os = "linux")
                && matches!(
                    error.kind(),
                    io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
                ) =>
        {
            Err(FilesError::Io(error))
        }
        Err(error) => Ok(Some(error.to_string())),
    }
}

/// Puts the bytes in the new file. A test can make it stop half way, as on a full disk.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn fill(file: &mut std::fs::File, bytes: &[u8], shown: &Path) -> Result<(), FilesError> {
    hooks::park_blocking("before_stage_write", shown);
    let written = if hooks::fails("stage_write", shown) {
        file.write_all(&bytes[..bytes.len() / 2])
            .and(Err(io::ErrorKind::StorageFull.into()))
    } else {
        file.write_all(bytes)
    };
    written.map_err(FilesError::Io)
}

/// Flushes the new file to the disk (on macOS past the disk's own cache, as `sync_all` does).
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn flush(file: &std::fs::File, shown: &Path) -> Result<(), FilesError> {
    let flushed = if hooks::fails("stage_flush", shown) {
        Err(io::Error::other("the flush failed (a test)"))
    } else {
        file.sync_all()
    };
    flushed.map_err(FilesError::Io)
}

/// The error of a step a test made fail.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn made_to_fail() -> io::Error {
    io::Error::other("a test made it fail")
}

/// The whole replacement: a temporary file in the target's folder that becomes the target.
#[cfg(windows)]
mod beside {
    use imperium_ipc::replace::{self, RenameError, Way};

    use super::*;

    /// The temporary file; removed when dropped unless it took the target's name.
    #[derive(Debug)]
    pub(super) struct Beside {
        file: Option<std::fs::File>,
    }

    impl Drop for Beside {
        fn drop(&mut self) {
            // By its handle. One that stays is removed as a leftover later.
            if let Some(file) = &self.file {
                let _ = replace::discard(file);
            }
        }
    }

    impl Beside {
        /// Renames it over the target, named in the held folder.
        pub(super) fn take_the_name_of(
            &self,
            target: &Opened,
            way: Way,
            shown: &Path,
        ) -> Result<(), RenameError> {
            if hooks::fails("rename", shown) {
                return Err(RenameError::Failed(made_to_fail()));
            }
            let unsupported = match way {
                Way::Posix => "rename_posix",
                Way::Plain => "rename_plain",
            };
            if hooks::fails(unsupported, shown) {
                return Err(RenameError::Unsupported(made_to_fail()));
            }
            let folder = target.parent.try_clone().map_err(RenameError::Failed)?;
            let file = self.file.as_ref();
            let file = file.ok_or_else(|| RenameError::Failed(io::ErrorKind::NotFound.into()))?;
            replace::rename_over(file, &folder.into_std_file(), stored_name(target), way)
        }

        /// The file, which has the target's name now.
        pub(super) fn into_file(mut self) -> Result<std::fs::File, FilesError> {
            let file = self.file.take().ok_or(FilesError::Missing)?;
            // The rename lasts through a crash once the volume's log is written, which this does.
            // The save itself is done, so a failure is only noted.
            if let Err(error) = file.sync_all() {
                tracing::debug!(%error, "a saved file's rename could not be flushed");
            }
            Ok(file)
        }
    }

    pub(super) fn stage(
        target: &Opened,
        old: &std::fs::File,
        name: String,
        bytes: &[u8],
        shown: &Path,
    ) -> Result<Staged, FilesError> {
        // A share may be anything behind the name its server gives, and does not take a rename
        // relative to a held folder.
        if target.final_path.to_string_lossy().starts_with(r"\\") {
            return Ok(Staged::InPlace("it is on a network share".to_owned()));
        }
        let file_system = replace::file_system(old).map_err(FilesError::Io)?;
        if let Some(why) = no_one_step(&file_system) {
            return Ok(Staged::InPlace(why));
        }
        let access = match replace::access_of(old) {
            Ok(access) => access,
            Err(error) => return Ok(Staged::InPlace(error.to_string())),
        };
        let folder = target.parent.try_clone().map_err(FilesError::Io)?;
        // Made with the old file's access list: nobody opens it whom that keeps out.
        let file = match replace::create_beside(&folder.into_std_file(), &name, &access) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(Staged::InPlace(
                    "no file can be made in its folder".to_owned(),
                ));
            }
            Err(error) => return Err(FilesError::Open(error.to_string())),
        };
        let mut beside = Beside { file: Some(file) };
        let file = beside.file.as_mut().ok_or(FilesError::Missing)?;
        let kept = if hooks::fails("metadata_copy", shown) {
            Err(made_to_fail())
        } else {
            replace::keep_metadata(old, file)
        };
        if let Some(why) = not_kept(kept)? {
            return Ok(Staged::InPlace(why));
        }
        fill(file, bytes, shown)?;
        flush(file, shown)?;
        Ok(Staged::Beside(beside))
    }
}

/// The whole replacement: a temporary file in the target's folder that becomes the target.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod beside {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};

    use rustix::fs::{XattrFlags, fgetxattr, flistxattr, fremovexattr, fsetxattr};
    use rustix::io::Errno;

    use super::*;

    /// An attribute macOS itself puts on the files a program makes, and that cannot be set.
    const SET_BY_THE_SYSTEM: &[u8] = b"com.apple.provenance";

    /// Largest buffer an attribute is read into; a file with a larger one is not replaced.
    const MOST_ATTRIBUTE_BYTES: usize = 64 * 1024 * 1024;

    /// The temporary file; removed when dropped unless it took the target's name.
    #[derive(Debug)]
    pub(super) struct Beside {
        folder: Dir,
        name: String,
        file: Option<std::fs::File>,
    }

    impl Drop for Beside {
        fn drop(&mut self) {
            if self.file.is_some() {
                let _ = self.folder.remove_file(&self.name);
            }
        }
    }

    impl Beside {
        /// Renames it over the target, both named in the held folder; gives the file.
        pub(super) fn take_the_name_of(
            mut self,
            target: &Opened,
            shown: &Path,
        ) -> Result<std::fs::File, FilesError> {
            let renamed = if hooks::fails("rename", shown) {
                Err(made_to_fail())
            } else {
                self.folder
                    .rename(&self.name, &target.parent, stored_name(target))
            };
            renamed.map_err(|error| {
                FilesError::Open(format!("the file could not be replaced: {error}"))
            })?;
            self.file.take().ok_or(FilesError::Missing)
        }
    }

    pub(super) fn stage(
        target: &Opened,
        old: &std::fs::File,
        name: String,
        bytes: &[u8],
        shown: &Path,
    ) -> Result<Staged, FilesError> {
        use cap_std::fs::OpenOptionsExt;
        #[cfg(target_os = "macos")]
        if let Some(why) = no_one_step(&file_system(old).map_err(FilesError::Io)?) {
            return Ok(Staged::InPlace(why));
        }
        let mut options = OpenOptions::new();
        // Nobody else reads it until it has the permissions of the file it stands for. On Linux
        // the mode also limits an access list the folder gives; on macOS it does not (see below).
        options.write(true).create_new(true).mode(0o600);
        let folder = target.parent.try_clone().map_err(FilesError::Io)?;
        let file = match folder.open_with(&name, &options) {
            Ok(file) => file.into_std(),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(Staged::InPlace(
                    "no file can be made in its folder".to_owned(),
                ));
            }
            Err(error) => return Err(FilesError::Open(error.to_string())),
        };
        let mut beside = Beside {
            folder,
            name,
            file: Some(file),
        };
        let file = beside.file.as_mut().ok_or(FilesError::Missing)?;
        // An entry the folder gave the new file lets its user read it whatever the mode is, so it
        // goes before the bytes come. No call makes a file with an access list in a held folder:
        // who opens the empty file before this line can still read what is written to it.
        #[cfg(target_os = "macos")]
        if let Some(why) = not_kept(keep_access_list(old, file))? {
            return Ok(Staged::InPlace(why));
        }
        fill(file, bytes, shown)?;
        let kept = if hooks::fails("metadata_copy", shown) {
            Err(made_to_fail())
        } else {
            keep_metadata(old, file)
        };
        if let Some(why) = not_kept(kept)? {
            return Ok(Staged::InPlace(why));
        }
        flush(file, shown)?;
        Ok(Staged::Beside(beside))
    }

    /// An error that says what could not be kept.
    fn said(what: &str, error: impl Into<io::Error>) -> io::Error {
        let error = error.into();
        io::Error::new(error.kind(), format!("{what} could not be kept ({error})"))
    }

    #[cfg(target_os = "macos")]
    fn keep_access_list(old: &std::fs::File, new: &std::fs::File) -> io::Result<()> {
        imperium_ipc::copy_access_list(old, new).map_err(|error| said("its access list", error))
    }

    /// Gives `new` the group, extended attributes and mode of `old`, and on macOS its access list,
    /// flags and creation time, or says what it cannot have.
    fn keep_metadata(old: &std::fs::File, new: &std::fs::File) -> io::Result<()> {
        let read = |file: &std::fs::File| file.metadata().map_err(|error| said("its owner", error));
        let (had, has) = (read(old)?, read(new)?);
        if had.uid() != has.uid() {
            return Err(io::Error::other("it belongs to another user"));
        }
        if had.gid() != has.gid() {
            fchown(new, None, Some(had.gid())).map_err(|error| said("its group", error))?;
        }
        copy_attributes(old, new).map_err(|error| said("its extended attributes", error))?;
        #[cfg(target_os = "macos")]
        keep_access_list(old, new)?;
        // After those: a change of group clears set-id bits, and an access list sets the mode.
        new.set_permissions(std::fs::Permissions::from_mode(had.mode() & 0o7777))
            .map_err(|error| said("its permissions", error))?;
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::FileTimesExt;
            had.created()
                .and_then(|made| new.set_times(std::fs::FileTimes::new().set_created(made)))
                .map_err(|error| said("its creation time", error))?;
            // Last: a flag may forbid the other changes.
            imperium_ipc::copy_flags(old, new).map_err(|error| said("its flags", error))?;
        }
        Ok(())
    }

    /// Leaves `new` with exactly the extended attributes of `old`: an access list `new` got from
    /// its folder is taken away again.
    fn copy_attributes(old: &std::fs::File, new: &std::fs::File) -> Result<(), Errno> {
        let wanted = attribute_names(old)?;
        for name in &wanted {
            let value = attribute(old, name)?;
            // The same value is not written again: a label may be right and not ours to set.
            if attribute(new, name).as_ref() != Ok(&value) {
                fsetxattr(new, name.as_slice(), &value, XattrFlags::empty())?;
                // macOS lets some of its own be set and keeps what it had.
                if cfg!(target_os = "macos") && attribute(new, name)? != value {
                    return Err(Errno::PERM);
                }
            }
        }
        for name in attribute_names(new)? {
            if !wanted.contains(&name) {
                fremovexattr(new, name.as_slice())?;
            }
        }
        Ok(())
    }

    fn attribute_names(file: &std::fs::File) -> Result<Vec<Vec<u8>>, Errno> {
        let list = match read_whole(|buffer| flistxattr(file, buffer)) {
            Ok(list) => list,
            // A file system without extended attributes.
            Err(Errno::NOTSUP | Errno::NOSYS) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(list
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty() && *name != SET_BY_THE_SYSTEM)
            .map(<[u8]>::to_vec)
            .collect())
    }

    fn attribute(file: &std::fs::File, name: &[u8]) -> Result<Vec<u8>, Errno> {
        read_whole(|buffer| fgetxattr(file, name, buffer))
    }

    /// All that `read` gives, into a buffer that grows until it is not filled; `ERANGE` when it is
    /// more than [`MOST_ATTRIBUTE_BYTES`]. A full buffer proves nothing: macOS reads a resource
    /// fork that does not fit up to the buffer's end and reports success.
    fn read_whole(
        mut read: impl FnMut(&mut [u8]) -> Result<usize, Errno>,
    ) -> Result<Vec<u8>, Errno> {
        // Linux's own limit on a list and on one value (`XATTR_LIST_MAX`, `XATTR_SIZE_MAX`).
        let mut size = 64 * 1024;
        while size <= MOST_ATTRIBUTE_BYTES {
            let mut buffer = vec![0u8; size];
            match read(&mut buffer) {
                Ok(length) if length < size => {
                    buffer.truncate(length);
                    return Ok(buffer);
                }
                Ok(_) | Err(Errno::RANGE) => size *= 4,
                Err(error) => return Err(error),
            }
        }
        Err(Errno::RANGE)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A source that cuts what does not fit without saying so, as macOS does with a resource
        /// fork, and one that refuses, as every other attribute does.
        #[test]
        fn an_attribute_is_read_whole_or_not_at_all() {
            for refuses in [false, true] {
                let read = |length: usize| {
                    read_whole(|buffer| {
                        if refuses && length > buffer.len() {
                            return Err(Errno::RANGE);
                        }
                        let read = length.min(buffer.len());
                        buffer[..read].fill(7);
                        Ok(read)
                    })
                };
                for length in [0, 5, 64 * 1024 - 1, 64 * 1024, 64 * 1024 + 1, 300_000] {
                    assert_eq!(read(length), Ok(vec![7; length]), "{length} {refuses}");
                }
                let over = read(MOST_ATTRIBUTE_BYTES + 1);
                assert_eq!(over, Err(Errno::RANGE), "{refuses}");
            }
            let refused = read_whole(|_| Err(Errno::PERM));
            assert_eq!(refused, Err(Errno::PERM));
        }
    }
}

/// The name of a save's temporary file: `.<name>.imperium-<16 hex digits>.tmp`.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos", windows)),
    allow(dead_code)
)]
fn leftover_name(target: &str, random: u64) -> String {
    // A long name is cut, so the whole stays within the 255 bytes a file system allows.
    let cut = target.floor_char_boundary(200);
    format!(".{}.imperium-{random:016x}.tmp", &target[..cut])
}

fn is_leftover_name(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .and_then(|rest| rest.rsplit_once(".imperium-"))
        .is_some_and(|(target, random)| {
            !target.is_empty()
                && random.len() == 16
                && random
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// Removes the temporary files saves that never ended left in `folder`: a regular file with one
/// name, called what a save calls them and more than a day old. Anything else is left alone, and
/// a file that cannot be removed waits for the next time.
pub(super) fn sweep_leftovers(folder: &Dir) {
    let Ok(entries) = folder.entries() else {
        return;
    };
    for entry in entries.take(SWEEP_ENTRIES).flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| is_leftover_name(name)) else {
            continue;
        };
        if is_leftover(folder, name).unwrap_or(false)
            && let Err(error) = folder.remove_file(name)
        {
            tracing::debug!(%error, "a leftover of a save could not be removed");
        }
    }
}

fn is_leftover(folder: &Dir, name: &str) -> io::Result<bool> {
    if !folder.symlink_metadata(name)?.is_file() {
        return Ok(false);
    }
    let metadata = open_no_follow(folder, name)?.metadata()?;
    let age = metadata.modified()?.into_std().elapsed();
    Ok(metadata.is_file()
        && judge::links(&metadata) == 1
        && age.is_ok_and(|age| age > LEFTOVER_AGE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn only_file_systems_that_replace_in_one_step_are_trusted_to() {
        let (whole, in_place) = if cfg!(windows) {
            (["NTFS", "ReFS"], ["exFAT", "FAT32", "CDFS"])
        } else {
            (["apfs", "hfs"], ["exfat", "msdos", "smbfs"])
        };
        for name in whole {
            assert_eq!(no_one_step(name), None);
        }
        for name in in_place {
            assert!(no_one_step(name).unwrap().contains(name));
        }
    }

    #[test]
    fn a_text_is_encoded_as_asked_with_its_mark() {
        let text = "caf\u{e9} \u{1f600}\r\n";
        assert_eq!(
            encode(text, FileEncoding::Utf8, false).unwrap(),
            text.as_bytes()
        );
        let marked = encode(text, FileEncoding::Utf8, true).unwrap();
        assert_eq!(marked[..3], [0xef, 0xbb, 0xbf]);
        assert_eq!(&marked[3..], text.as_bytes());
        assert_eq!(
            encode("a\u{e9}", FileEncoding::Utf16le, true).unwrap(),
            [0xff, 0xfe, b'a', 0, 0xe9, 0]
        );
        assert_eq!(
            encode("a\u{e9}", FileEncoding::Utf16be, true).unwrap(),
            [0xfe, 0xff, 0, b'a', 0, 0xe9]
        );
        for wide in [FileEncoding::Utf16le, FileEncoding::Utf16be] {
            assert!(matches!(
                encode("a", wide, false),
                Err(FilesError::BadSave(_))
            ));
        }
    }

    /// The limit counts the encoded bytes too: 4 MiB exactly passes, one byte more does not, and
    /// a text that only grows past it as UTF-16 is refused.
    #[test]
    fn a_text_over_the_limit_is_refused_as_sent_and_as_encoded() {
        let limit = usize::try_from(MAX_EDITABLE).unwrap();
        let text = "x".repeat(limit);
        assert!(encode(&text, FileEncoding::Utf8, false).is_ok());
        assert!(encode(&text, FileEncoding::Utf8, true).is_err());
        assert!(encode(&format!("{text}x"), FileEncoding::Utf8, false).is_err());
        assert!(encode(&text[..limit / 2], FileEncoding::Utf16le, true).is_err());
        assert!(encode(&text[..limit / 2 - 1], FileEncoding::Utf16le, true).is_ok());
    }

    #[test]
    fn a_leftover_is_known_by_its_whole_name() {
        assert!(is_leftover_name(&leftover_name("a.txt", 7)));
        let long = leftover_name(&"\u{e9}".repeat(120), u64::MAX);
        assert!(long.len() <= 255 && is_leftover_name(&long));
        for name in [
            "a.txt",
            ".a.txt.tmp",
            ".a.txt.imperium-12.tmp",
            "a.txt.imperium-0000000000000007.tmp",
            ".a.txt.imperium-000000000000000G.tmp",
            "..imperium-0000000000000007.tmpx",
            "..imperium-0000000000000007.tmp.txt",
        ] {
            assert!(!is_leftover_name(name), "{name}");
        }
    }
}
