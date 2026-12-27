//! Versioned, digest-bound send and settlement records, written under the test's target folder.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::vectors::{SOURCE_COMMIT, SUMS};
use super::{hex, sha256};

const SCHEMA: &str = "app-stop-meter/1";

/// Writes `records` for one scenario between a header and a digest line, reads the file back and
/// checks both.
pub(super) fn export(scenario: &str, records: &[Value]) {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("stop_meter");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join(format!("{scenario}.jsonl"));
    let header = json!({
        "schema": SCHEMA,
        "scenario": scenario,
        "source_commit": SOURCE_COMMIT,
        "vectors_sha256": hex(&sha256(SUMS.as_bytes())),
    });
    let mut body = format!("{header}\n");
    for record in records {
        body.push_str(&format!("{record}\n"));
    }
    let trailer = json!({"records_sha256": hex(&sha256(body.as_bytes()))});
    std::fs::write(&path, format!("{body}{trailer}\n")).unwrap();

    let written = std::fs::read_to_string(&path).unwrap();
    let (kept, last) = written
        .trim_end()
        .rsplit_once('\n')
        .expect("a header and a trailer");
    let last: Value = serde_json::from_str(last).unwrap();
    assert_eq!(
        last["records_sha256"],
        hex(&sha256(format!("{kept}\n").as_bytes()))
    );
    assert_eq!(kept.lines().count(), records.len() + 1);
}
