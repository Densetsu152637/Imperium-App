//! Replays the App's request accounting against Ratio's completion reserve. CPU conformance only:
//! a scripted endpoint stands for the backend, so nothing here proves what a device did.
//!
//! The vectors, fixture and reference model under `stop_meter/` are copied unchanged from Ratio;
//! `stop_meter/APP.md` says what the App does not show or does not do.

// The vendored fixture names `ratio_check::sha256` and `ratio_check::hex`; this crate stands in
// for that package, which the pinned Ratio release is not asked to supply.
extern crate self as ratio_check;

mod common;

#[path = "stop_meter/app.rs"]
mod app;
#[allow(dead_code)]
#[path = "stop_meter/fixture.rs"]
mod fixture;
#[path = "stop_meter/meter.rs"]
mod meter;
#[allow(dead_code)]
#[path = "stop_meter/model.rs"]
mod model;
#[path = "stop_meter/records.rs"]
mod records;
#[path = "stop_meter/vectors.rs"]
mod vectors;

use sha2::Digest as _;

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    sha2::Sha256::digest(bytes).into()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
