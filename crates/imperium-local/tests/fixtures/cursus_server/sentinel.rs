//! Native lookup of a fixture-specific library. Windows maps only file data. The Linux
//! fixture library contains a constant and is linked without startup code or dependencies.

use std::ffi::c_void;
#[cfg(target_os = "linux")]
use std::ffi::{CStr, CString, c_char, c_int};
use std::io;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::ptr;

use super::contract::SENTINEL_LIBRARY;

#[cfg(windows)]
const LOAD_LIBRARY_AS_DATAFILE: u32 = 0x0000_0002;
#[cfg(windows)]
const ERROR_MOD_NOT_FOUND: i32 = 126;
/// What Windows Server 2025 reports instead for an absent library loaded as data.
#[cfg(windows)]
const ERROR_FILE_NOT_FOUND: i32 = 2;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}

#[cfg(windows)]
pub(super) fn detected_library() -> io::Result<String> {
    let name: Vec<_> = std::ffi::OsStr::new(SENTINEL_LIBRARY)
        .encode_wide()
        .chain([0])
        .collect();
    // The name is NUL-terminated, the reserved handle is null and this maps only file data.
    let module =
        unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_AS_DATAFILE) };
    if module.is_null() {
        let error = io::Error::last_os_error();
        return if matches!(
            error.raw_os_error(),
            Some(ERROR_MOD_NOT_FOUND | ERROR_FILE_NOT_FOUND)
        ) {
            Ok("none".into())
        } else {
            Err(error)
        };
    }
    // This releases the non-null handle from LoadLibraryExW above.
    if unsafe { FreeLibrary(module) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(SENTINEL_LIBRARY.into())
}

#[cfg(target_os = "linux")]
#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlclose(module: *mut c_void) -> c_int;
    fn dlerror() -> *const c_char;
}

#[cfg(target_os = "linux")]
pub(super) fn detected_library() -> io::Result<String> {
    const RTLD_NOW: c_int = 2;
    let name = CString::new(SENTINEL_LIBRARY).expect("fixture basename has no NUL");
    // The basename is NUL-terminated. The fixture is linked with its executable directory
    // in the runpath, and the test supplies only a data-only library under this name.
    let module = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
    if module.is_null() {
        // Read the error immediately. The message is valid until this thread calls dlerror again.
        let error = unsafe { dlerror() };
        if error.is_null() {
            return Err(io::Error::other("fixture loader returned no error message"));
        }
        // The non-null loader diagnostic is NUL-terminated.
        let diagnostic = unsafe { CStr::from_ptr(error) }.to_string_lossy();
        return if diagnostic.ends_with("No such file or directory") {
            Ok("none".into())
        } else {
            Err(io::Error::other(diagnostic.into_owned()))
        };
    }
    // Release the non-null handle returned by dlopen.
    if unsafe { dlclose(module) } != 0 {
        return Err(io::Error::other("could not release the fixture library"));
    }
    Ok(SENTINEL_LIBRARY.into())
}
