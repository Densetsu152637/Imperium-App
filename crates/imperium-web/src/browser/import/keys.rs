//! The key a Chromium-family browser seals its cookies with, from where the system keeps it for
//! the user: DPAPI on Windows, the Keychain on macOS, the Secret Service on Linux. Each asks
//! through the system's own rules and prompt; a refusal is final, with no other route.
//!
//! The app-bound key (`app_bound_encrypted_key`) is never read.

use std::path::Path;

use zeroize::Zeroizing;

use super::{BrowserKind, System};

/// Whose key is asked for.
#[derive(Debug)]
pub struct KeyRequest<'a> {
    pub system: System,
    pub browser: BrowserKind,
    /// The browser's data folder, which holds `Local State`.
    pub user_data: &'a Path,
}

/// The key is not there, or the user or the system refused it.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the browser's key is not available")]
pub struct KeyUnavailable;

/// Where keys come from. A test gives its own, so none reads the machine's key store.
pub trait KeySource {
    /// On Windows the AES-256 key itself; on macOS and Linux the password it is derived from.
    fn secret(&self, request: &KeyRequest<'_>) -> Result<Zeroizing<Vec<u8>>, KeyUnavailable>;
}

/// The keys of this machine's user.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemKeys;

impl KeySource for SystemKeys {
    fn secret(&self, request: &KeyRequest<'_>) -> Result<Zeroizing<Vec<u8>>, KeyUnavailable> {
        if request.system != System::current() {
            return Err(KeyUnavailable);
        }
        system_secret(request).ok_or(KeyUnavailable)
    }
}

/// `Local State`'s `os_crypt.encrypted_key`: base64 of `DPAPI` and the sealed key.
#[cfg(windows)]
fn system_secret(request: &KeyRequest<'_>) -> Option<Zeroizing<Vec<u8>>> {
    use base64::Engine as _;

    #[derive(serde::Deserialize)]
    struct LocalState {
        os_crypt: OsCrypt,
    }
    #[derive(serde::Deserialize)]
    struct OsCrypt {
        encrypted_key: String,
    }

    let state = std::fs::read(request.user_data.join("Local State")).ok()?;
    let state: LocalState = serde_json::from_slice(&state).ok()?;
    let sealed = base64::engine::general_purpose::STANDARD
        .decode(state.os_crypt.encrypted_key)
        .ok()?;
    unprotect(sealed.strip_prefix(b"DPAPI")?)
}

/// Opens what DPAPI sealed for this user, with no prompt.
#[cfg(windows)]
#[allow(unsafe_code)]
fn unprotect(sealed: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    use zeroize::Zeroize as _;

    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(sealed.len()).ok()?,
        pbData: sealed.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: `input` points at `sealed`, which outlives the call and is only read; the unused
    // pointers may be null; `output` is a valid out-pointer.
    let opened = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if opened == 0 {
        return None;
    }
    if output.pbData.is_null() {
        return (output.cbData == 0).then(Zeroizing::default);
    }
    // SAFETY: on success `output` is `cbData` bytes that DPAPI allocated for this caller.
    let plain = unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
    let copy = Zeroizing::new(plain.to_vec());
    plain.zeroize();
    // SAFETY: the buffer came from DPAPI, is freed once, and `plain` is not used after it.
    unsafe { LocalFree(output.pbData.cast()) };
    Some(copy)
}

/// The "Safe Storage" item of the browser, through the Keychain's own prompt.
#[cfg(target_os = "macos")]
fn system_secret(request: &KeyRequest<'_>) -> Option<Zeroizing<Vec<u8>>> {
    let account = match request.browser {
        BrowserKind::Chrome => "Chrome",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Edge => "Microsoft Edge",
        BrowserKind::Brave => "Brave",
        BrowserKind::Firefox => return None,
    };
    let entry = keyring::Entry::new(&format!("{account} Safe Storage"), account).ok()?;
    entry.get_secret().ok().map(Zeroizing::new)
}

/// The item Chromium stores under its `application` attribute. A locked one is unlocked through
/// the service's prompt only.
#[cfg(target_os = "linux")]
fn system_secret(request: &KeyRequest<'_>) -> Option<Zeroizing<Vec<u8>>> {
    use std::collections::HashMap;

    use dbus_secret_service::{EncryptionType, SecretService};

    let application = match request.browser {
        BrowserKind::Chrome => "chrome",
        BrowserKind::Chromium => "chromium",
        // Edge and Brave name their own; Chromium's name is not tried instead, which would be
        // another browser's key.
        BrowserKind::Edge => "msedge",
        BrowserKind::Brave => "brave",
        BrowserKind::Firefox => return None,
    };
    let service = SecretService::connect(EncryptionType::Dh).ok()?;
    let found = service
        .search_items(HashMap::from([("application", application)]))
        .ok()?;
    let item = match found.unlocked.first() {
        Some(item) => item,
        None => {
            let item = found.locked.first()?;
            item.unlock().ok()?;
            item
        }
    };
    item.get_secret().ok().map(Zeroizing::new)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn system_secret(_request: &KeyRequest<'_>) -> Option<Zeroizing<Vec<u8>>> {
    None
}

#[cfg(all(test, windows))]
mod tests {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    use super::*;

    /// Seals `plain` for this user, as Chromium does with its key.
    #[allow(unsafe_code)]
    fn protect(plain: &[u8]) -> Vec<u8> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(plain.len()).unwrap(),
            pbData: plain.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: `input` points at `plain`, only read; the unused pointers may be null;
        // `output` is a valid out-pointer.
        let sealed = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        assert_ne!(sealed, 0);
        // SAFETY: on success `output` is `cbData` bytes, freed once below.
        unsafe {
            let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData.cast());
            bytes
        }
    }

    #[test]
    fn the_dpapi_reader_opens_what_the_same_user_sealed() {
        use base64::Engine as _;

        let key = [7u8; 32];
        let mut sealed = b"DPAPI".to_vec();
        sealed.extend(protect(&key));
        let dir = tempfile::tempdir().unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&sealed);
        std::fs::write(
            dir.path().join("Local State"),
            serde_json::json!({ "os_crypt": { "encrypted_key": encoded } }).to_string(),
        )
        .unwrap();

        let request = KeyRequest {
            system: System::Windows,
            browser: BrowserKind::Chrome,
            user_data: dir.path(),
        };
        assert_eq!(SystemKeys.secret(&request).unwrap().as_slice(), key);
        assert!(unprotect(&protect(b"")).unwrap().is_empty());

        let mut tampered = protect(&key);
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(unprotect(&tampered).is_none());
    }
}
