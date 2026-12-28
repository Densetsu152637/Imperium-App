//! A power request: the system stays awake while the handle is open. The display may sleep.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Power::{
    PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
};
use windows_sys::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};

/// Closing the handle withdraws the request, and Windows does that when the process ends.
pub(crate) struct Request(HANDLE);

// The handle is only closed, which any thread may do.
unsafe impl Send for Request {}

impl Request {
    pub(crate) fn new() -> std::io::Result<Self> {
        let mut why: Vec<u16> = "An Imperium agent is working\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            // POWER_REQUEST_CONTEXT_VERSION
            Version: 0,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: why.as_mut_ptr(),
            },
        };
        // SAFETY: `context` and the string it points to live across the call.
        let handle = unsafe { PowerCreateRequest(&context) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let request = Request(handle);
        // SAFETY: the handle is the open one just made.
        if unsafe { PowerSetRequest(request.0, PowerRequestSystemRequired) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(request)
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: the handle is open and closed once.
        unsafe { CloseHandle(self.0) };
    }
}
