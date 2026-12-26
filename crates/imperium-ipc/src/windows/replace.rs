//! Replacing a file with a new one through handles: the user's saves (`files.write`).
//!
//! A new file is made in a held folder with the old one's access list ([`access_of`],
//! [`create_beside`]), given the rest of what that had ([`keep_metadata`]) and renamed over it in
//! one step ([`rename_over`]). The folder is always
//! the open handle, never a path, so a folder swapped for a link meanwhile redirects nothing.
//! `ReplaceFileW` and `MoveFileExW` take paths, and so do Win32's own named streams; the native
//! calls (`NtCreateFile`, `NtSetInformationFile`) take a root handle, so they are used here.
//!
//! What is carried over: the group, the access list and the integrity label of the security
//! descriptor, the creation time, the attributes a user sets, and every named stream. What cannot
//! be carried over is an error, and the caller keeps the old file instead: another owner,
//! encryption, compression, sparseness, integrity streams and extended attributes. Not noticed:
//! audit rules and resource attributes (reading or setting them needs privileges the daemon does
//! not have) and the object id that old shortcuts track a file by.

use std::ffi::c_void;
use std::io;
use std::mem::offset_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_EA_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS, FILE_SYNCHRONOUS_IO_NONALERT,
    FileEaInformation, FileRenameInformation, FileRenameInformationEx, NtCreateFile,
    NtQueryInformationFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, HANDLE, NTSTATUS,
    OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, STATUS_ACCESS_DENIED, STATUS_CANNOT_DELETE,
    STATUS_DELETE_PENDING, STATUS_FILE_LOCK_CONFLICT, STATUS_INVALID_DEVICE_REQUEST,
    STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_NOT_IMPLEMENTED,
    STATUS_NOT_SUPPORTED, STATUS_SHARING_VIOLATION, STATUS_USER_MAPPED_FILE, UNICODE_STRING,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION,
    OBJECT_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, SE_DACL_AUTO_INHERIT_REQ,
    SE_DACL_PROTECTED, SECURITY_DESCRIPTOR_CONTROL, SetKernelObjectSecurity,
    SetSecurityDescriptorControl,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_INTEGRITY_STREAM, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_SPARSE_FILE,
    FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_TEMPORARY, FILE_BASIC_INFO, FILE_DISPOSITION_INFO,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_STREAM_INFO, FileBasicInfo, FileDispositionInfo, FileStreamInfo,
    GetFileInformationByHandleEx, GetVolumeInformationByHandleW, SetFileInformationByHandle,
    WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{Descriptor, take_wide};

/// States a new file would not have. A file in one of them is not replaced.
const NOT_CARRIED: [(u32, &str); 4] = [
    (FILE_ATTRIBUTE_ENCRYPTED, "it is encrypted"),
    (FILE_ATTRIBUTE_COMPRESSED, "it is compressed"),
    (FILE_ATTRIBUTE_SPARSE_FILE, "it is a sparse file"),
    (
        FILE_ATTRIBUTE_INTEGRITY_STREAM,
        "it has an integrity stream",
    ),
];

/// The attributes given to the new file.
const CARRIED: u32 = FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_TEMPORARY
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

/// Most bytes of named streams copied; a file with more is not replaced.
const MOST_STREAM_BYTES: u64 = 64 * 1024 * 1024;
/// Most bytes the list of a file's streams may take.
const MOST_STREAM_LIST: usize = 1024 * 1024;

/// The two one-step renames, in the order they are tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// POSIX semantics (NTFS and ReFS from Windows 10 1709): the old file may be open, as long as
    /// whoever opened it shares it for deleting.
    Posix,
    /// The older call. It is refused while anyone, the caller included, has the old file open.
    Plain,
}

/// Why a rename did not happen. The old file is as it was.
#[derive(Debug)]
pub enum RenameError {
    /// Windows or the file system does not know this way.
    Unsupported(io::Error),
    /// A program holds the old or the new file, or the user may not delete the old one (Windows
    /// answers both alike): worth another try.
    Held(io::Error),
    Failed(io::Error),
}

/// The name of the file system `file` is on, such as `NTFS`.
///
/// # Errors
/// When Windows cannot say.
pub fn file_system(file: &std::fs::File) -> io::Result<String> {
    let mut name = [0u16; 261];
    // SAFETY: the handle is `file`'s own and open for the call. `name` is writable and its length
    // in characters is passed with it; every other out-parameter is optional and null.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let end = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    Ok(String::from_utf16_lossy(&name[..end]))
}

/// Who may open a file: its access list and its integrity label.
pub struct Access(Descriptor);

/// The access list and the integrity label of `file`, for a new file to be made with.
///
/// # Errors
/// When they cannot be read.
pub fn access_of(file: &std::fs::File) -> io::Result<Access> {
    let parts = DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
    let (descriptor, _) = security(file, parts).map_err(|error| said("its access list", error))?;
    // Protected: Windows adds nothing of what the folder gives. `keep_metadata` sets the list
    // again as the old file has it, protected or not.
    set_control(&descriptor, SE_DACL_PROTECTED)?;
    Ok(Access(descriptor))
}

/// Makes the new file `name` in `folder`, which must not exist, open for everything a replacement
/// does. Other programs may read it but not write it while it is open.
///
/// It has `access` from the start. Were that set on a file made with what the folder gives, a
/// program let in by the folder could open the file in between, and an open handle keeps its
/// rights whatever the access list says later.
///
/// # Errors
/// When the name exists or is not one plain name, or no file may be made there.
pub fn create_beside(
    folder: &std::fs::File,
    name: &str,
    access: &Access,
) -> io::Result<std::fs::File> {
    open_relative(
        folder,
        &plain_name(name)?,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | WRITE_DAC | WRITE_OWNER,
        FILE_SHARE_READ | FILE_SHARE_DELETE,
        FILE_CREATE,
        Some(&access.0),
    )
}

/// Gives `new` what `old` has besides its bytes (see the module's documentation), and checks that
/// it has it. `new` comes from [`create_beside`] with the access of `old`, so it never shows its
/// bytes to anyone `old` does not.
///
/// # Errors
/// When something cannot be kept; the message says what. `new` is then not fit to replace `old`.
pub fn keep_metadata(old: &std::fs::File, new: &std::fs::File) -> io::Result<()> {
    let (had, has) = (basic_info(old)?, basic_info(new)?);
    for (attribute, why) in NOT_CARRIED {
        // Nor is one that the folder gave the new file and the old one does not have.
        if (had.FileAttributes | has.FileAttributes) & attribute != 0 {
            return Err(io::Error::other(format!(
                "{why}, or its folder makes it so"
            )));
        }
    }
    if extended_attributes(old).map_err(|error| said("its extended attributes", error))? != 0 {
        return Err(io::Error::other("it has extended attributes"));
    }
    if security(old, OWNER_SECURITY_INFORMATION)?.1 != security(new, OWNER_SECURITY_INFORMATION)?.1
    {
        return Err(io::Error::other("it belongs to another user"));
    }
    for (part, what) in [
        (GROUP_SECURITY_INFORMATION, "its group"),
        (LABEL_SECURITY_INFORMATION, "its integrity label"),
        // Last: it may take the right to change the others away.
        (DACL_SECURITY_INFORMATION, "its access list"),
    ] {
        copy_security(old, new, part).map_err(|error| said(what, error))?;
    }
    copy_streams(old, new).map_err(|error| said("its named streams", error))?;
    copy_basic_info(&had, new).map_err(|error| said("its attributes", error))
}

/// Renames `new` over the file `name` in `folder`, in one step.
///
/// # Errors
/// [`RenameError`]; nothing changed then.
pub fn rename_over(
    new: &std::fs::File,
    folder: &std::fs::File,
    name: &str,
    way: Way,
) -> Result<(), RenameError> {
    let name = plain_name(name).map_err(RenameError::Failed)?;
    // The name follows the fixed part, whose own size may count some of it as padding.
    let size = (offset_of!(FILE_RENAME_INFO, FileName) + size_of_val(name.as_slice()))
        .max(size_of::<FILE_RENAME_INFO>());
    // u64 elements keep the buffer aligned for the structure.
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `info` points to a zeroed, aligned buffer of at least `size` bytes, which holds the
    // structure and the whole name after its fixed part; `FileName` is reached with `&raw mut`, so
    // no reference to the one-element array is made and the write stays within the buffer.
    unsafe {
        match way {
            Way::Posix => {
                (*info).Anonymous.Flags =
                    FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
            }
            Way::Plain => (*info).Anonymous.ReplaceIfExists = 1,
        }
        (*info).RootDirectory = folder.as_raw_handle();
        (*info).FileNameLength = size_of_val(name.as_slice()) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            (&raw mut (*info).FileName).cast::<u16>(),
            name.len(),
        );
    }
    let class = match way {
        Way::Posix => FileRenameInformationEx,
        Way::Plain => FileRenameInformation,
    };
    let mut done = IO_STATUS_BLOCK::default();
    // SAFETY: both handles are borrowed files', open for the call. The buffer is the structure
    // both classes take (`FILE_RENAME_INFORMATION`, which `FILE_RENAME_INFO` mirrors), at least
    // `size` bytes long; `new` is a synchronous handle, so nothing is written after the return.
    let status = unsafe {
        NtSetInformationFile(
            new.as_raw_handle(),
            &mut done,
            buffer.as_ptr().cast(),
            size as u32,
            class,
        )
    };
    if status >= 0 {
        return Ok(());
    }
    let error = status_error(status);
    Err(match status {
        STATUS_INVALID_INFO_CLASS
        | STATUS_INVALID_PARAMETER
        | STATUS_INVALID_DEVICE_REQUEST
        | STATUS_NOT_IMPLEMENTED
        | STATUS_NOT_SUPPORTED => RenameError::Unsupported(error),
        STATUS_SHARING_VIOLATION
        | STATUS_ACCESS_DENIED
        | STATUS_USER_MAPPED_FILE
        | STATUS_DELETE_PENDING
        | STATUS_CANNOT_DELETE
        | STATUS_FILE_LOCK_CONFLICT => RenameError::Held(error),
        _ => RenameError::Failed(error),
    })
}

/// Deletes the file `file` is open on once it is closed, whatever its name is by then.
///
/// # Errors
/// When Windows refuses.
pub fn discard(file: &std::fs::File) -> io::Result<()> {
    set_info(
        file,
        FileDispositionInfo,
        &FILE_DISPOSITION_INFO { DeleteFile: 1 },
    )
}

/// An error that says what could not be kept.
fn said(what: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{what} could not be kept ({error})"))
}

fn status_error(status: NTSTATUS) -> io::Error {
    // SAFETY: a plain table lookup on the value; no memory is passed.
    io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)
}

/// One name in UTF-16, refused when it could lead anywhere but the folder it is used in.
fn plain_name(name: &str) -> io::Result<Vec<u16>> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/', ':', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a plain file name",
        ));
    }
    Ok(name.encode_utf16().collect())
}

/// Opens `name` relative to the open handle `root`: a file of a folder, or, from a file's own
/// handle, its stream `:name:$DATA`. A link is opened itself, never followed. A file made here gets
/// `security`, or else what its folder gives.
fn open_relative(
    root: &std::fs::File,
    name: &[u16],
    access: u32,
    share: u32,
    disposition: u32,
    security: Option<&Descriptor>,
) -> io::Result<std::fs::File> {
    let length = u16::try_from(size_of_val(name))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "the name is too long"))?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_ptr().cast_mut(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: security.map_or(null(), |descriptor| descriptor.0.cast_const().cast()),
        SecurityQualityOfService: null(),
    };
    let mut handle: HANDLE = null_mut();
    let mut done = IO_STATUS_BLOCK::default();
    // SAFETY: `attributes` points to `name`, and that to the caller's characters with their exact
    // length (the call only reads them); all outlive the call, as do the borrowed `root` and the
    // valid descriptor `security` holds, which is only read too.
    // `handle` and `done` are valid out-pointers; the allocation size and the extended attributes
    // are optional and null. The open is synchronous, so nothing is written after the return.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut done,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
            null(),
            0,
        )
    };
    if status < 0 {
        return Err(status_error(status));
    }
    // SAFETY: the call succeeded, so `handle` is a new file handle nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) }.into())
}

fn set_info<T>(file: &std::fs::File, class: i32, info: &T) -> io::Result<()> {
    // SAFETY: the handle is `file`'s own and open for the call; `info` is a live value read for
    // exactly its size. The callers in this file pass the structure that belongs to `class`.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            class,
            (&raw const *info).cast(),
            size_of::<T>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn basic_info(file: &std::fs::File) -> io::Result<FILE_BASIC_INFO> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the handle is `file`'s own and open for the call; `info` is the writable structure
    // of this class, passed with its size.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Gives `new` the creation time and the [`CARRIED`] attributes of `had`.
fn copy_basic_info(had: &FILE_BASIC_INFO, new: &std::fs::File) -> io::Result<()> {
    // The archive attribute says that the file changed since its last backup, which it did.
    let wanted = (had.FileAttributes & CARRIED) | FILE_ATTRIBUTE_ARCHIVE;
    set_info(
        new,
        FileBasicInfo,
        // A time of zero is left as it is.
        &FILE_BASIC_INFO {
            CreationTime: had.CreationTime,
            FileAttributes: wanted,
            ..FILE_BASIC_INFO::default()
        },
    )?;
    if basic_info(new)?.FileAttributes & CARRIED != wanted {
        return Err(io::Error::other("the file system did not take them"));
    }
    Ok(())
}

/// How many bytes of extended attributes `file` has (WSL keeps Linux modes and owners in them).
fn extended_attributes(file: &std::fs::File) -> io::Result<u32> {
    let mut info = FILE_EA_INFORMATION::default();
    let mut done = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is `file`'s own and open for the call; `info` is the writable structure
    // of this class, passed with its size, and `done` a valid out-pointer.
    let status = unsafe {
        NtQueryInformationFile(
            file.as_raw_handle(),
            &mut done,
            (&raw mut info).cast(),
            size_of::<FILE_EA_INFORMATION>() as u32,
            FileEaInformation,
        )
    };
    if status < 0 {
        return Err(status_error(status));
    }
    Ok(info.EaSize)
}

/// One part of the file's security descriptor, and that part as text to compare.
fn security(
    file: &std::fs::File,
    part: OBJECT_SECURITY_INFORMATION,
) -> io::Result<(Descriptor, String)> {
    let mut descriptor: *mut c_void = null_mut();
    // SAFETY: the handle is `file`'s own and open for the call; the owner, group, DACL and SACL
    // out-pointers are optional and null; `descriptor` is a valid out-pointer.
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            part,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    // Allocated by the call above with LocalAlloc, as `Descriptor` frees it.
    let descriptor = Descriptor(descriptor);
    let mut text: *mut u16 = null_mut();
    // SAFETY: `descriptor` is valid; `text` is a valid out-pointer; the length is optional.
    let converted = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            SDDL_REVISION_1,
            part,
            &mut text,
            null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    // A part the file does not have, such as a label, may have no text at all.
    let text = if text.is_null() {
        String::new()
    } else {
        take_wide(text)
    };
    Ok((descriptor, comparable(&text)))
}

/// The text of one part of a security descriptor without the flags that only record how its
/// entries were made (`AI`, `AR`). `P`, protected from what the folder gives, stays.
fn comparable(text: &str) -> String {
    let (kind, rest) = match text.split_once(':') {
        Some((kind @ ("D" | "S"), rest)) => (kind, rest),
        _ => return text.to_owned(),
    };
    let (flags, entries) = rest.split_at(rest.find('(').unwrap_or(rest.len()));
    let flags = flags.replace("AI", "").replace("AR", "");
    format!("{kind}:{flags}{entries}")
}

/// Turns one control bit of a descriptor on.
fn set_control(descriptor: &Descriptor, bit: SECURITY_DESCRIPTOR_CONTROL) -> io::Result<()> {
    // SAFETY: `descriptor` holds a valid descriptor in writable memory that nothing else uses
    // during the call, which changes only the control bit named.
    if unsafe { SetSecurityDescriptorControl(descriptor.0, bit, bit) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Gives `new` one part of the security descriptor of `old` exactly, inherited entries included,
/// and reads it back.
fn copy_security(
    old: &std::fs::File,
    new: &std::fs::File,
    part: OBJECT_SECURITY_INFORMATION,
) -> io::Result<()> {
    let (descriptor, wanted) = security(old, part)?;
    if security(new, part)?.1 == wanted {
        return Ok(());
    }
    if part == DACL_SECURITY_INFORMATION {
        // Asks Windows to keep the mark that the inherited entries follow the folder.
        set_control(&descriptor, SE_DACL_AUTO_INHERIT_REQ)?;
    }
    // Not `SetSecurityInfo`, which works the inherited entries out again from the folder.
    // SAFETY: the handle is `new`'s own and open for the call; `descriptor` is valid and only
    // read.
    let ok = unsafe { SetKernelObjectSecurity(new.as_raw_handle(), part, descriptor.0) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if security(new, part)?.1 != wanted {
        return Err(io::Error::other("Windows changed it"));
    }
    Ok(())
}

/// A named stream: its name as Windows lists it (`:name:$DATA`) and its size.
type StreamEntry = (Vec<u16>, u64);

/// Copies every named stream of `old` to `new`.
fn copy_streams(old: &std::fs::File, new: &std::fs::File) -> io::Result<()> {
    let named = named_streams(old)?;
    let bytes = named
        .iter()
        .fold(0u64, |sum, (_, size)| sum.saturating_add(*size));
    if bytes > MOST_STREAM_BYTES {
        return Err(io::Error::other("they are over 64 MiB"));
    }
    for (name, _) in &named {
        let mut from = open_relative(
            old,
            name,
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            None,
        )?;
        // A stream has the access list of its file, which `new` was made with. `new` may delete the
        // file, and Windows opens a stream of it only for someone who shares that.
        let mut to = open_relative(
            new,
            name,
            FILE_GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            FILE_CREATE,
            None,
        )?;
        io::copy(&mut from, &mut to)?;
        to.sync_all()?;
    }
    Ok(())
}

fn named_streams(file: &std::fs::File) -> io::Result<Vec<StreamEntry>> {
    let mut size = 4096;
    loop {
        // u64 elements keep the buffer aligned for the structures.
        let mut buffer = vec![0u64; size / 8];
        // SAFETY: the handle is `file`'s own and open for the call; `buffer` is writable, aligned
        // and `size` bytes long.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                size as u32,
            )
        };
        if ok != 0 {
            let bytes: Vec<u8> = buffer.iter().flat_map(|part| part.to_ne_bytes()).collect();
            return streams_listed(&bytes)
                .ok_or_else(|| io::Error::other("their list could not be read"));
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_HANDLE_EOF) => return Ok(Vec::new()),
            Some(ERROR_MORE_DATA | ERROR_INSUFFICIENT_BUFFER) if size < MOST_STREAM_LIST => {
                size *= 4;
            }
            _ => return Err(error),
        }
    }
}

/// The named streams in a list of `FILE_STREAM_INFO` entries, without the file's own bytes
/// (`::$DATA`); `None` when the list is not well formed.
fn streams_listed(list: &[u8]) -> Option<Vec<StreamEntry>> {
    let mut found = Vec::new();
    let mut at = 0usize;
    loop {
        let entry = list.get(at..)?;
        let word = |offset: usize| -> Option<u32> {
            let bytes = entry.get(offset..offset + 4)?;
            Some(u32::from_ne_bytes(bytes.try_into().ok()?))
        };
        let next = word(offset_of!(FILE_STREAM_INFO, NextEntryOffset))? as usize;
        let length = word(offset_of!(FILE_STREAM_INFO, StreamNameLength))? as usize;
        let size_at = offset_of!(FILE_STREAM_INFO, StreamSize);
        let size = i64::from_ne_bytes(entry.get(size_at..size_at + 8)?.try_into().ok()?);
        let name_at = offset_of!(FILE_STREAM_INFO, StreamName);
        let name: Vec<u16> = entry
            .get(name_at..name_at + length)?
            .as_chunks()
            .0
            .iter()
            .map(|unit| u16::from_ne_bytes(*unit))
            .collect();
        let colon = u16::from(b':');
        // Only a name that starts with a colon is a stream of the file it is opened from.
        if name.first() != Some(&colon) {
            return None;
        }
        if name.get(1) != Some(&colon) {
            found.push((name, u64::try_from(size).ok()?));
        }
        if next == 0 {
            return Some(found);
        }
        at = at.checked_add(next)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    fn open_folder(path: &Path) -> std::fs::File {
        std::fs::OpenOptions::new()
            .read(true)
            // FILE_FLAG_BACKUP_SEMANTICS: a folder can be opened.
            .custom_flags(0x0200_0000)
            .open(path)
            .unwrap()
    }

    /// Makes `name` with the access of an ordinary file, where the test is not about that.
    fn create(folder: &std::fs::File, name: &str) -> io::Result<std::fs::File> {
        create_beside(folder, name, &access_of(&tempfile::tempfile()?)?)
    }

    fn whole_replacements(folder: &std::fs::File) -> bool {
        matches!(file_system(folder).unwrap().as_str(), "NTFS" | "ReFS")
    }

    #[test]
    fn a_file_is_made_only_under_a_plain_new_name() {
        let dir = tempfile::tempdir().unwrap();
        let folder = open_folder(dir.path());
        for name in ["", ".", "..", r"a\b", "a/b", "a:b", r"..\x", "a\0b"] {
            assert!(create(&folder, name).is_err(), "{name:?}");
        }
        let mut made = create(&folder, "new.txt").unwrap();
        made.write_all(b"new").unwrap();
        assert_eq!(std::fs::read(dir.path().join("new.txt")).unwrap(), b"new");
        let again = create(&folder, "new.txt").unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
        discard(&made).unwrap();
        drop(made);
        assert!(!dir.path().join("new.txt").exists());
    }

    /// The first way replaces a file that is open; the second one only when nobody has it open.
    #[test]
    fn each_way_replaces_the_old_file_in_one_step() {
        let dir = tempfile::tempdir().unwrap();
        let folder = open_folder(dir.path());
        if !whole_replacements(&folder) {
            eprintln!("skipped: the temporary folder is on another file system");
            return;
        }
        let target = dir.path().join("target.txt");
        for (way, open) in [(Way::Posix, true), (Way::Plain, false)] {
            std::fs::write(&target, "old").unwrap();
            let mut reader = std::fs::File::open(&target).unwrap();
            let mut new = create(&folder, "new.tmp").unwrap();
            new.write_all(b"new").unwrap();
            if open {
                rename_over(&new, &folder, "target.txt", way).unwrap();
                let mut seen = String::new();
                reader.read_to_string(&mut seen).unwrap();
                assert_eq!(seen, "old", "the open file is still the old one");
            } else {
                drop(reader);
                rename_over(&new, &folder, "target.txt", way).unwrap();
            }
            drop(new);
            assert_eq!(std::fs::read(&target).unwrap(), b"new");
            assert!(!dir.path().join("new.tmp").exists());
        }
    }

    #[test]
    fn a_file_held_without_sharing_it_for_deleting_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let folder = open_folder(dir.path());
        if !whole_replacements(&folder) {
            eprintln!("skipped: the temporary folder is on another file system");
            return;
        }
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "old").unwrap();
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&target)
            .unwrap();
        let new = create(&folder, "new.tmp").unwrap();
        let refused = rename_over(&new, &folder, "target.txt", Way::Posix);
        assert!(matches!(refused, Err(RenameError::Held(_))), "{refused:?}");
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(rename_over(&new, &folder, r"..\out.txt", Way::Posix).is_err());
    }

    #[test]
    fn streams_the_access_list_attributes_and_creation_time_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let folder = open_folder(dir.path());
        if !whole_replacements(&folder) {
            eprintln!("skipped: the temporary folder is on another file system");
            return;
        }
        let path = dir.path().join("old.txt");
        std::fs::write(&path, "old").unwrap();
        let zone = "[ZoneTransfer]\r\nZoneId=3\r\n";
        let (first, second) = ("Zone.Identifier", "notes of mine");
        std::fs::write(dir.path().join(format!("old.txt:{first}")), zone).unwrap();
        std::fs::write(dir.path().join(format!("old.txt:{second}")), "").unwrap();
        // One protected entry: nothing of what the folder gives.
        super::super::restrict_to_current_user(&path).unwrap();
        let old = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        set_info(
            &old,
            FileBasicInfo,
            &FILE_BASIC_INFO {
                // 2020-09-13, in 100 ns since 1601.
                CreationTime: 132_444_736_000_000_000,
                FileAttributes: FILE_ATTRIBUTE_HIDDEN,
                ..FILE_BASIC_INFO::default()
            },
        )
        .unwrap();

        let new = create_beside(&folder, "new.txt", &access_of(&old).unwrap()).unwrap();
        let access = |file: &std::fs::File| security(file, DACL_SECURITY_INFORMATION).unwrap().1;
        keep_metadata(&old, &new).unwrap();
        assert_eq!(access(&old), access(&new));
        assert!(access(&new).starts_with("D:P"), "{}", access(&new));
        let had = old.metadata().unwrap();
        let has = new.metadata().unwrap();
        assert_eq!(has.creation_time(), had.creation_time());
        assert_ne!(has.file_attributes() & FILE_ATTRIBUTE_HIDDEN, 0);
        assert_eq!(named_streams(&new).unwrap().len(), 2);
        drop(new);
        let copied = dir.path().join(format!("new.txt:{first}"));
        assert_eq!(std::fs::read_to_string(copied).unwrap(), zone);
        assert!(std::fs::read(dir.path().join(format!("new.txt:{second}"))).is_ok());
    }

    /// The new file never has what its folder gives and the old file does not, not even before
    /// `keep_metadata`; after that a list that follows the folder is again marked as one.
    #[test]
    fn a_file_is_made_with_the_access_list_of_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let (private, shared) = (dir.path().join("private"), dir.path().join("shared"));
        std::fs::write(&private, "old").unwrap();
        super::super::restrict_to_current_user(&private).unwrap();
        // Everyone, by its well-known id, on every file of the folder.
        let granted = std::process::Command::new("icacls")
            .arg(dir.path())
            .args(["/grant", "*S-1-1-0:(OI)(CI)(R)"])
            .output()
            .unwrap();
        assert!(granted.status.success(), "{granted:?}");
        std::fs::write(&shared, "old").unwrap();

        let folder = open_folder(dir.path());
        let access = |file: &std::fs::File| security(file, DACL_SECURITY_INFORMATION).unwrap().1;
        let (private, shared) = (
            std::fs::File::open(private).unwrap(),
            std::fs::File::open(shared).unwrap(),
        );
        assert!(access(&shared).contains(";;;WD)"), "{}", access(&shared));
        assert!(!access(&private).contains(";;;WD)"), "{}", access(&private));

        let new = create_beside(&folder, "new-1", &access_of(&private).unwrap()).unwrap();
        assert_eq!(access(&new), access(&private));

        let new = create_beside(&folder, "new-2", &access_of(&shared).unwrap()).unwrap();
        keep_metadata(&shared, &new).unwrap();
        assert_eq!(access(&new), access(&shared));
        assert!(!access(&new).starts_with("D:P"), "{}", access(&new));
    }

    #[test]
    fn only_the_flags_that_record_history_are_left_out_of_a_comparison() {
        assert_eq!(comparable("D:PAI(A;;FA;;;SY)"), "D:P(A;;FA;;;SY)");
        assert_eq!(comparable("D:ARAI(A;ID;FA;;;SY)"), "D:(A;ID;FA;;;SY)");
        assert_eq!(comparable("D:(A;;FA;;;SY)"), "D:(A;;FA;;;SY)");
        assert_eq!(comparable("S:AI(ML;;NW;;;LW)"), "S:(ML;;NW;;;LW)");
        assert_eq!(comparable("O:BA"), "O:BA");
        assert_eq!(comparable(""), "");
    }

    #[test]
    fn a_list_of_streams_is_read_and_a_broken_one_is_refused() {
        let entry = |name: &str, size: i64, next: u32| {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_ne_bytes).collect();
            let mut bytes = Vec::new();
            bytes.extend(next.to_ne_bytes());
            bytes.extend((name.len() as u32).to_ne_bytes());
            bytes.extend(size.to_ne_bytes());
            bytes.extend(size.to_ne_bytes());
            bytes.extend(name);
            bytes.resize(bytes.len().next_multiple_of(8), 0);
            bytes
        };
        let first = entry("::$DATA", 5, 0);
        assert!(streams_listed(&first).unwrap().is_empty());
        let mut both = entry("::$DATA", 5, first.len() as u32);
        both.extend(entry(":a:$DATA", 7, 0));
        let named: Vec<u16> = ":a:$DATA".encode_utf16().collect();
        assert_eq!(streams_listed(&both), Some(vec![(named, 7)]));
        // Cut short, leading out of the list, and not a stream's name.
        assert!(streams_listed(&both[..both.len() - 16]).is_none());
        assert!(streams_listed(&entry("::$DATA", 5, 4096)).is_none());
        assert!(streams_listed(&entry(r"\x:a:$DATA", 5, 0)).is_none());
        assert!(streams_listed(&[]).is_none());
    }
}
