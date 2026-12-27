//! The secrets a paired computer's user granted to one task. The values live here only, in
//! memory: they are overwritten when the task ends or its lease runs out (a re-attach sends them
//! again), passed to the task's commands as environment variables, and removed from everything
//! this computer stores or sends.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use imperium_protocol::methods::PoolSecretGrant;

/// Most secrets of one task.
const MAX_GRANTS: usize = 32;
/// Shortest value that can be removed from output without ruining it.
const MIN_VALUE: usize = 4;
/// Longest value.
const MAX_VALUE: usize = 16 * 1024;
const GONE: &[u8] = b"[redacted]";

/// A value that is overwritten when dropped.
struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&mut self.0);
    }
}

#[derive(Default)]
struct Held {
    values: Vec<(String, Secret)>,
    /// Every name the task was ever given.
    names: BTreeSet<String>,
}

#[derive(Default)]
pub(super) struct Grants(Mutex<Held>);

impl Grants {
    /// Holds what a start or a re-attach brings. A re-attach must bring every name again, or
    /// files a command already wrote could be stored with a value this side no longer knows.
    ///
    /// The error names the variable, never a value.
    pub(super) fn set(&self, grants: &[PoolSecretGrant]) -> Result<(), String> {
        if grants.len() > MAX_GRANTS {
            return Err("too many secrets".into());
        }
        let mut names = BTreeSet::new();
        for grant in grants {
            imperium_sandbox::refuse_granted_name(&grant.name).map_err(|e| e.to_string())?;
            let value = &grant.value;
            if value.len() < MIN_VALUE || value.len() > MAX_VALUE || value.contains('\0') {
                return Err(format!("the value of {} cannot be taken", grant.name));
            }
            if !names.insert(grant.name.clone()) {
                return Err(format!("{} is given twice", grant.name));
            }
        }
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !held.names.is_subset(&names) {
            return Err("a secret the task holds was not sent again".into());
        }
        held.values = grants
            .iter()
            .map(|g| (g.name.clone(), Secret(g.value.clone().into_bytes())))
            .collect();
        held.names = names;
        Ok(())
    }

    /// Overwrites the values; the names are kept.
    pub(super) fn clear(&self) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.values.clear();
    }

    /// Whether the task was given secrets whose values are not held now.
    pub(super) fn missing(&self) -> bool {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.values.is_empty() && !held.names.is_empty()
    }

    pub(super) fn names(&self) -> Vec<String> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.names.iter().cloned().collect()
    }

    /// The variables of one command.
    pub(super) fn env(&self) -> Vec<(String, String)> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.values
            .iter()
            .map(|(name, value)| (name.clone(), String::from_utf8_lossy(&value.0).into_owned()))
            .collect()
    }

    /// `bytes` without any held value, plain, base64 or URL-encoded. `None` while a granted
    /// value is not held: what cannot be redacted must not be stored or sent.
    pub(super) fn redact_bytes(&self, bytes: Vec<u8>) -> Option<Vec<u8>> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if held.values.is_empty() && !held.names.is_empty() {
            return None;
        }
        Some(without(&held, bytes))
    }

    /// [`Self::redact_bytes`] for text, which is withheld whole when it cannot be redacted.
    pub(super) fn redact(&self, text: &str) -> String {
        match self.redact_bytes(text.as_bytes().to_vec()) {
            Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            None => "[withheld: the lease ran out]".to_string(),
        }
    }

    /// Redacts every string of an event.
    pub(super) fn redact_json(&self, value: &mut serde_json::Value) {
        match value {
            // The held values only: an event's own words must survive a lapsed lease, and what a
            // command or the model wrote went through `redact` before it got here.
            serde_json::Value::String(text) => {
                let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                let bytes = without(&held, text.as_bytes().to_vec());
                *text = String::from_utf8_lossy(&bytes).into_owned();
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| self.redact_json(v)),
            serde_json::Value::Object(map) => map.values_mut().for_each(|v| self.redact_json(v)),
            _ => {}
        }
    }

    /// Test hook: whether the store holds `sentinel`.
    #[cfg(test)]
    pub(super) fn holds(&self, sentinel: &str) -> bool {
        self.env().iter().any(|(_, value)| value.contains(sentinel))
    }
}

/// The ways a value shows in output, longest first.
fn forms(value: &[u8]) -> Vec<Vec<u8>> {
    let mut forms = vec![value.to_vec()];
    // Only the characters that do not depend on what follows the value (a newline, padding).
    let stable = value.len() * 8 / 6;
    for engine in [&STANDARD_NO_PAD, &URL_SAFE_NO_PAD] {
        let encoded = engine.encode(value).into_bytes();
        if stable >= 8 {
            forms.push(encoded[..stable].to_vec());
        }
        forms.push(encoded);
    }
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    for (upper, space_plus) in [(true, false), (false, false), (true, true)] {
        let mut out = Vec::new();
        for &b in value {
            if plain(b) {
                out.push(b);
            } else if b == b' ' && space_plus {
                out.push(b'+');
            } else if upper {
                out.extend(format!("%{b:02X}").into_bytes());
            } else {
                out.extend(format!("%{b:02x}").into_bytes());
            }
        }
        forms.push(out);
    }
    forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    forms.dedup();
    forms
}

fn replaced(bytes: Vec<u8>, needle: &[u8]) -> Vec<u8> {
    if needle.is_empty() || !bytes.windows(needle.len()).any(|w| w == needle) {
        return bytes;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(needle) {
            out.extend_from_slice(GONE);
            at += needle.len();
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    out
}

/// `bytes` without any value `held` holds.
fn without(held: &Held, mut bytes: Vec<u8>) -> Vec<u8> {
    for (_, value) in &held.values {
        for form in forms(&value.0) {
            bytes = replaced(bytes, &form);
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(name: &str, value: &str) -> PoolSecretGrant {
        PoolSecretGrant {
            name: name.into(),
            value: value.into(),
        }
    }

    #[test]
    fn a_granted_value_is_removed_plain_base64_and_url_encoded() {
        let grants = Grants::default();
        grants
            .set(&[grant("FOO_API_KEY", "sk se/cret+value")])
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode("sk se/cret+value\n");
        for shown in ["sk se/cret+value", &encoded, "sk%20se%2Fcret%2Bvalue"] {
            let out = grants.redact(&format!("a {shown} b"));
            assert!(out.contains("[redacted]"), "{out}");
            assert!(!out.contains(&shown[..12]), "{out}");
        }
        assert_eq!(grants.env()[0].0, "FOO_API_KEY");
    }

    #[test]
    fn after_the_lease_the_value_is_gone_and_a_reattach_must_send_it_again() {
        let grants = Grants::default();
        grants.set(&[grant("A_KEY", "sentinel-123")]).unwrap();
        assert!(grants.holds("sentinel-123"));
        grants.clear();
        assert!(!grants.holds("sentinel-123"));
        assert_eq!(grants.redact_bytes(b"sentinel-123".to_vec()), None);
        assert!(!grants.redact("sentinel-123").contains("sentinel"));
        assert!(grants.set(&[]).is_err());
        grants.set(&[grant("A_KEY", "sentinel-123")]).unwrap();
        assert!(grants.holds("sentinel-123"));
    }

    #[test]
    fn refusals_name_the_variable_and_never_the_value() {
        let grants = Grants::default();
        let error = grants
            .set(&[grant("imperium.x", "sentinel-123")])
            .unwrap_err();
        assert!(!error.contains("sentinel"), "{error}");
        assert!(grants.set(&[grant("A", "abc")]).is_err());
    }
}
