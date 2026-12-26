//! What a test of another crate needs to run a command in the Landlock tier. Behind the
//! `test-support` feature, which no production build turns on.

use std::sync::atomic::{AtomicBool, Ordering};

static IGNORE_SOCKETS: AtomicBool = AtomicBool::new(false);

pub(crate) fn sockets_ignored() -> bool {
    IGNORE_SOCKETS.load(Ordering::Relaxed)
}

/// Whether this kernel can run a Landlock test, with commands' TCP on or off as `network` says.
/// From here on this process treats the host as one without session sockets, as this crate's own
/// tests do: every desktop and hosted runner has them, and only Landlock ABI 9 can deny them.
///
/// # Panics
///
/// With `IMPERIUM_REQUIRE_LANDLOCK=1` (CI's Linux `rust` job sets it), when the kernel cannot:
/// there a skip is a failure.
#[must_use]
pub fn landlock_test_can_run(network: bool) -> bool {
    IGNORE_SOCKETS.store(true, Ordering::Relaxed);
    let Err(error) = crate::probe_landlock_tier(network) else {
        return true;
    };
    let required = std::env::var("IMPERIUM_REQUIRE_LANDLOCK").is_ok_and(|value| value == "1");
    assert!(
        !required,
        "Landlock is required here but unavailable: {error}"
    );
    eprintln!("skipped: {error}");
    false
}
