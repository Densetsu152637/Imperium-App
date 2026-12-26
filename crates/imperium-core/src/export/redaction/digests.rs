//! The unsalted digests of unredacted text that events carry: a task's `lineage` (over its brief),
//! a written harness's `closure_hash` (over its source) and the `hash` of an escalation
//! `profile` (over its prompt). Beside the redacted text each would let whoever gets the export
//! try guesses until one matches, so an export holds a stand-in: as long as the digest, the same
//! wherever it was the same, and made with a salt that is dropped with the pass.

use std::collections::BTreeSet;

use imperium_api::encoding::hex;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::RedactionError;

/// Each digest in `events` with its stand-in.
pub(super) fn stand_ins(events: &impl serde::Serialize) -> Result<StandIns, RedactionError> {
    let failed = || RedactionError::Unredactable("the session's digests".into());
    let events = serde_json::to_value(events).map_err(|_| failed())?;
    let mut found = BTreeSet::new();
    collect(&events, "", &mut found);
    let mut salt = [0u8; 32];
    getrandom::fill(&mut salt).map_err(|_| failed())?;
    Ok(StandIns(
        found
            .into_iter()
            .map(|digest| {
                let mut salted = Sha256::new();
                salted.update(salt);
                salted.update(digest.as_bytes());
                let mut stand_in = hex(&salted.finalize());
                stand_in.truncate(digest.len());
                (digest, stand_in)
            })
            .collect(),
    ))
}

/// The digests in `value`, which the field `within` holds.
fn collect(value: &Value, within: &str, found: &mut BTreeSet<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect(item, within, found)),
        Value::Object(fields) => {
            for (key, value) in fields {
                let named = matches!(key.as_str(), "lineage" | "closure_hash")
                    || (key == "hash" && within == "profile");
                match value {
                    // Shorter is no digest of ours, and might be part of any word.
                    Value::String(text)
                        if named
                            && (16..=64).contains(&text.len())
                            && text.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                    {
                        found.insert(text.clone());
                    }
                    _ => collect(value, key, found),
                }
            }
        }
        _ => {}
    }
}

#[derive(Default)]
pub(super) struct StandIns(Vec<(String, String)>);

impl StandIns {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Replaces every digest in `text`, also one written in a sentence. The length stays.
    pub(super) fn apply(&self, text: &mut String) {
        for (digest, stand_in) in &self.0 {
            if text.contains(digest.as_str()) {
                *text = text.replace(digest.as_str(), stand_in);
            }
        }
    }
}
