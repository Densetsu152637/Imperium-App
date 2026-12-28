//! The guard on the compiled default of `mcp.builtin.lookup.enabled`: it may be on only when the
//! committed L8 record, `docs/eval/lookup-l8.json`, passed every bar for the packs and the trace
//! contract of this build. No record is read at run time.

use imperium_config::LOOKUP_SERVER_DEFAULT;
use imperium_core::lookup_packs::{LOCK, Lock};
use imperium_lookup::LOOKUP_SCHEMA;
use serde_json::{Value, json};

/// The packs the default covers.
const PACKS: [&str; 3] = ["wordnet", "rust-std", "python-docs"];
/// The smallest sets L8 accepts: items per arm and kind, and control items.
const DEFINITIONS: usize = 100;
const SIGNATURES: usize = 100;
const CONTROLS: usize = 50;

/// Whether `record` allows the default to be on. Anything absent or unreadable says no.
fn allows(record: Option<&str>, lock: &Lock) -> bool {
    let Some(record) = record.and_then(|text| serde_json::from_str::<Value>(text).ok()) else {
        return false;
    };
    let size = |arm: &str, kind: &str| record["arms"][arm][kind].as_str().map_or(0, str::len);
    let sets = ["without", "with"]
        .iter()
        .all(|arm| size(arm, "definition") >= DEFINITIONS && size(arm, "signature") >= SIGNATURES)
        && size("with", "control_calls") >= CONTROLS;
    let measured = record["packs"].as_array().map_or(&[][..], Vec::as_slice);
    let packs = measured.len() == PACKS.len()
        && PACKS.iter().all(|name| {
            lock.pack.iter().any(|entry| {
                entry.name == *name
                    && entry.release.state == "built"
                    && !entry.release.sha256.is_empty()
                    && measured.iter().any(|pack| {
                        pack["name"] == *name
                            && pack["version"] == entry.version.as_str()
                            && pack["sha256"] == entry.release.sha256.as_str()
                    })
            })
        });
    record["verdict"] == "pass" && record["lookup_schema"] == LOOKUP_SCHEMA && sets && packs
}

fn lock() -> Lock {
    Lock::parse(LOCK).expect("the compiled lock")
}

#[test]
fn lookup_default() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/eval/lookup-l8.json"
    );
    let record = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("{path}: {error}"),
    };
    // A constant on purpose: the assertion guards the line that flips it.
    let on = LOOKUP_SERVER_DEFAULT;
    assert!(
        !on || allows(record.as_deref(), &lock()),
        "LOOKUP_SERVER_DEFAULT is on, but docs/eval/lookup-l8.json is missing, did not pass, \
         is stale or used smaller sets"
    );
}

#[test]
fn lookup_default_covers_only_the_three_core_packs() {
    let lock = lock();
    let core: Vec<&str> = lock
        .pack
        .iter()
        .filter(|entry| entry.tier == "core")
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(core, PACKS);
}

#[test]
fn lookup_default_needs_a_current_passing_record() {
    let mut lock = lock();
    for entry in &mut lock.pack {
        entry.release.state = "built".into();
        entry.release.sha256 = "a".repeat(64);
    }
    let arm = json!({
        "definition": "1".repeat(DEFINITIONS),
        "signature": "1".repeat(SIGNATURES),
        "control_calls": "0".repeat(CONTROLS),
    });
    let packs: Vec<Value> = lock
        .pack
        .iter()
        .map(
            |entry| json!({"name": entry.name, "version": entry.version, "sha256": "a".repeat(64)}),
        )
        .collect();
    let good = json!({
        "verdict": "pass",
        "lookup_schema": LOOKUP_SCHEMA,
        "packs": packs,
        "arms": {"without": arm, "with": arm},
    });
    assert!(allows(Some(&good.to_string()), &lock));
    assert!(!allows(None, &lock));
    assert!(!allows(Some("not json"), &lock));

    let changed = |pointer: &str, value: Value| {
        let mut record = good.clone();
        *record.pointer_mut(pointer).expect("a field") = value;
        allows(Some(&record.to_string()), &lock)
    };
    assert!(!changed("/verdict", json!("fail")));
    assert!(!changed("/verdict", json!("not shown")));
    assert!(!changed("/lookup_schema", json!(LOOKUP_SCHEMA + 1)));
    assert!(!changed("/packs/0/sha256", json!("b".repeat(64))));
    assert!(!changed("/packs/1/version", json!("0")));
    assert!(!changed("/packs", json!([])));
    assert!(!changed("/arms/with/definition", json!("1".repeat(99))));
    assert!(!changed("/arms/without/signature", json!("1".repeat(99))));
    assert!(!changed("/arms/with/control_calls", json!("0".repeat(49))));

    // A pack that is not published has no hash a record could match.
    lock.pack[0].release.state = "pending".into();
    assert!(!allows(Some(&good.to_string()), &lock));
}
