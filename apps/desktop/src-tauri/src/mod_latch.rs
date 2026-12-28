//! What refuses both native relays (terminals, `terminal.rs`; file saves, `file_write.rs`) until
//! the app restarts: a trusted mod that runs in the app's own window, and on Windows a `WebView2`
//! policy that changes what the window loads (`webview2_policy.rs`). One state, managed once: a
//! refusal either relay sees holds for both.

use std::sync::{Arc, Mutex, PoisonError};

use imperium_protocol::methods::{ModInfo, ModListResult};

/// Asks the operating system for a policy that refuses the relays.
pub(crate) type Policy = Box<dyn Fn() -> Option<String> + Send + Sync>;

struct Inner {
    /// Why the relays are refused until the app restarts, once a reason was seen.
    latched: Mutex<Option<String>>,
    policy: Policy,
}

#[derive(Clone)]
pub struct ModLatch(Arc<Inner>);

impl Default for ModLatch {
    fn default() -> Self {
        Self::new()
    }
}

impl ModLatch {
    pub fn new() -> Self {
        Self::with_policy(Box::new(crate::webview2_policy::refusal))
    }

    pub(crate) fn with_policy(policy: Policy) -> Self {
        let latch = Self(Arc::new(Inner {
            latched: Mutex::new(None),
            policy,
        }));
        // Looked at now too: a policy removed later may already have shaped the window.
        let _ = latch.refusal();
        latch
    }

    /// `Err` with the reason when the relays are refused until the app restarts.
    pub(crate) fn refusal(&self) -> Result<(), String> {
        let mut latched = self
            .0
            .latched
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if latched.is_none() {
            *latched = (self.0.policy)();
        }
        match &*latched {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }

    /// Decides from the daemon's install state alone, and latches on a main-context mod.
    pub(crate) fn judge(&self, list: &ModListResult) -> Result<(), String> {
        self.refusal()?;
        let Some(module) = list.mods.iter().find(|module| runs_in_main_window(module)) else {
            return Ok(());
        };
        let reason = format!(
            "terminals are off and files cannot be saved: the mod `{}` is trusted to run in the \
             app's own window and could type into a terminal or save files. Remove it and restart \
             Imperium.",
            module.id
        );
        *self
            .0
            .latched
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(reason.clone());
        tracing::warn!("relays refused until restart: a main-context mod is installed");
        Err(reason)
    }
}

/// Whether an installed mod could run in the app's own window and was trusted to: what the
/// daemon's install state says, nothing from the webview.
fn runs_in_main_window(module: &ModInfo) -> bool {
    module.main_context && module.trusted && !module.modified
}
