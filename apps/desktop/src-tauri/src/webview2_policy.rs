//! Windows lets registry policy change how `WebView2` starts: extra browser arguments (a remote
//! debugging port), another browser folder, another release channel. Any of them for this app
//! means the window may not be what the app thinks it is, so the native relays refuse
//! (`mod_latch.rs`). Only the user's own policy hive is read. macOS and Linux have no such check;
//! the environment variables that do the same are refused by `Guard` on every system.

/// Why the relays are refused by a `WebView2` policy, if one is set for this app.
#[cfg(not(windows))]
pub(crate) fn refusal() -> Option<String> {
    None
}

#[cfg(windows)]
pub(crate) use registry::refusal;
#[cfg(all(windows, test))]
pub(crate) use registry::refused_under;

#[cfg(windows)]
mod registry {
    use std::io::ErrorKind;

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

    const BASE: &str = r"Software\Policies\Microsoft\Edge\WebView2";
    const SETTINGS: [&str; 4] = [
        "AdditionalBrowserArguments",
        "BrowserExecutableFolder",
        "ReleaseChannelPreference",
        "ChannelSearchKind",
    ];
    /// The value names that apply to this app: its executable, or every app.
    const APPS: [&str; 2] = ["imperium-desktop.exe", "*"];

    pub(crate) fn refusal() -> Option<String> {
        refused_under(&RegKey::predef(HKEY_CURRENT_USER), BASE)
    }

    /// Looks under `root\base`. A key or value that cannot be read refuses too.
    pub(crate) fn refused_under(root: &RegKey, base: &str) -> Option<String> {
        let refused = |setting: &str| {
            Some(format!(
                "the WebView2 policy `{setting}` is set for this app (or cannot be read), which \
                 changes what its window loads: remove it and restart Imperium. Terminals are off \
                 and files cannot be saved."
            ))
        };
        for setting in SETTINGS {
            let key = match root.open_subkey_with_flags(format!(r"{base}\{setting}"), KEY_READ) {
                Ok(key) => key,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => return refused(setting),
            };
            for app in APPS {
                match key.get_raw_value(app) {
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    _ => return refused(setting),
                }
            }
        }
        None
    }
}
