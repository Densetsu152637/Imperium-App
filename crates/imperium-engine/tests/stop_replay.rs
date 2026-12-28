//! Test contract for offering one optional reconsideration before a turn stops. Everything here is
//! simulated: scripted records, a mock receiver and no model, device or external effect. See
//! `stop_replay/README.md` for what is not covered.

#[path = "stop_replay/buffer.rs"]
mod buffer;
#[path = "stop_replay/compose.rs"]
mod compose;
#[path = "stop_replay/decide.rs"]
mod decide;
#[path = "stop_replay/effects.rs"]
mod effects;
#[path = "stop_replay/ledger.rs"]
mod ledger;

use sha2::Digest as _;

pub fn digest(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
