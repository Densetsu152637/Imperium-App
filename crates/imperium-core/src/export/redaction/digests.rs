//! The unsalted digests of unredacted text that events carry: a task's `lineage` (over its brief),
//! a written harness's `closure_hash` (over its source) and the `hash` of an escalation
//! `profile` (over its prompt). Beside the redacted text each would let whoever gets the export
//! try guesses until one matches, so an export holds a stand-in: as long as the digest, the same
//! wherever it was the same, and made with a salt that is dropped with the pass. A scope's
//! `fingerprint` (over its tool results) is one of them.
//!
//! A digest is found by the field that holds it, and a closure hash also by the words the engine
//! writes before one in text ([`CLOSURE_LEADS`]).

use std::collections::BTreeSet;

use imperium_api::encoding::hex;
use imperium_engine::ratio::CLOSURE_LEADS;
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
    // Longest first: one that starts another would otherwise leave the rest of it in the text.
    let mut found: Vec<String> = found.into_iter().collect();
    found.sort_by_key(|digest| std::cmp::Reverse(digest.len()));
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
        Value::String(text) => written(text, found),
        Value::Array(items) => items.iter().for_each(|item| collect(item, within, found)),
        Value::Object(fields) => {
            for (key, value) in fields {
                let named = holds_digest(within, key);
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

/// Whether the field `key`, itself inside `within`, holds a digest.
fn holds_digest(within: &str, key: &str) -> bool {
    matches!(key, "lineage" | "closure_hash" | "fingerprint")
        || (key == "hash" && within == "profile")
}

/// The closure hashes `text` names: 64 hex digits after one of [`CLOSURE_LEADS`].
fn written(text: &str, found: &mut BTreeSet<String>) {
    for lead in CLOSURE_LEADS {
        for (at, _) in text.match_indices(lead) {
            let after = &text[at + lead.len()..];
            let digits = after.bytes().take_while(u8::is_ascii_hexdigit).count();
            if digits == 64 {
                found.insert(after[..digits].to_string());
            }
        }
    }
}

#[derive(Default)]
pub(super) struct StandIns(Vec<(String, String)>);

impl StandIns {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the field `key`, itself inside `within`, holds `value` as a digest that has a
    /// stand-in.
    pub(super) fn covers(&self, within: &str, key: &str, value: &Value) -> bool {
        holds_digest(within, key)
            && value
                .as_str()
                .is_some_and(|text| self.0.iter().any(|(digest, _)| digest == text))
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
