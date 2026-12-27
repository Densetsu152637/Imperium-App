//! Every gated call of a pool session is asked of the computer that sent the task. There are no
//! allow rules, no auto mode and no stored approvals here: without an answer that names exactly
//! this call, nothing runs.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

/// The answer to one `permission_request`.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct Decision {
    pub(super) task_id: String,
    #[serde(default)]
    pub(super) epoch: u64,
    pub(super) call_id: String,
    /// The digest of the call that was shown to the user.
    pub(super) digest: String,
    pub(super) allow: bool,
}

fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (at, key) in keys.into_iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                canonical(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// SHA-256, in hex, of the canonical JSON of `{tool, arguments}`.
pub(super) fn digest(tool: &str, arguments: &Value) -> String {
    let mut text = String::new();
    canonical(&json!({"tool": tool, "arguments": arguments}), &mut text);
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The calls of one task that wait for an answer.
#[derive(Default)]
pub(super) struct Pending(Mutex<HashMap<String, (String, oneshot::Sender<bool>)>>);

impl Pending {
    fn held(&self) -> std::sync::MutexGuard<'_, HashMap<String, (String, oneshot::Sender<bool>)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn ask(&self, call_id: &str, digest: &str) -> oneshot::Receiver<bool> {
        let (answer, answered) = oneshot::channel();
        self.held()
            .insert(call_id.to_string(), (digest.to_string(), answer));
        answered
    }

    /// Takes the request back; a later answer to it does nothing.
    pub(super) fn withdraw(&self, call_id: &str) {
        self.held().remove(call_id);
    }

    /// `false` when nothing waits for this answer, or it names another call.
    pub(super) fn decide(&self, decision: &Decision) -> bool {
        let mut held = self.held();
        if held
            .get(&decision.call_id)
            .is_none_or(|(digest, _)| *digest != decision.digest)
        {
            return false;
        }
        held.remove(&decision.call_id)
            .is_some_and(|(_, answer)| answer.send(decision.allow).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(digest: &str) -> Decision {
        Decision {
            task_id: "t".into(),
            epoch: 0,
            call_id: "c".into(),
            digest: digest.into(),
            allow: true,
        }
    }

    #[test]
    fn the_digest_does_not_depend_on_the_order_of_keys() {
        let one: Value = serde_json::from_str(r#"{"a":1,"b":{"c":2,"d":3}}"#).unwrap();
        let two: Value = serde_json::from_str(r#"{"b":{"d":3,"c":2},"a":1}"#).unwrap();
        assert_eq!(digest("run_command", &one), digest("run_command", &two));
        assert_ne!(digest("run_command", &one), digest("read_file", &one));
    }

    #[test]
    fn only_an_answer_to_this_call_counts_and_a_withdrawn_one_never() {
        let pending = Pending::default();
        let mut waits = pending.ask("c", "right");
        assert!(!pending.decide(&answer("other")));
        assert!(pending.decide(&answer("right")));
        assert_eq!(waits.try_recv(), Ok(true));
        let _waits = pending.ask("c", "right");
        pending.withdraw("c");
        assert!(!pending.decide(&answer("right")));
    }
}
