//! What a test turns off, on its own thread, to show that the final scan stands on its own. None of
//! it exists outside a test build.

use std::cell::Cell;

thread_local! {
    /// The redaction pass finds nothing.
    pub(crate) static PASS_OFF: Cell<bool> = const { Cell::new(false) };
    /// A chosen binary artefact is not searched before it is added.
    pub(crate) static BYTE_CHECK_OFF: Cell<bool> = const { Cell::new(false) };
}
