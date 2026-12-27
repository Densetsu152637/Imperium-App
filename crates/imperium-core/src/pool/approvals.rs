//! Every gated call of a pool session is asked of the computer that sent the task. There are no
//! allow rules, no auto mode and no stored approvals on the worker: without an answer, signed by
//! that computer's approval key, that names exactly this call, nothing runs. The computer that
//! sent the task judges each request on its own arguments ([`judge`]) before its own rules.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use imperium_remote_proto::keys::{RelayPublicKey, RelaySigningKey, SIGNATURE_LEN};
use imperium_remote_proto::sign::{self, SignatureType};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

/// The answer to one `permission_request`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Decision {
    pub(super) task_id: String,
    #[serde(default)]
    pub(super) epoch: u64,
    pub(super) call_id: String,
    /// The digest of the call that was shown to the user.
    pub(super) digest: String,
    pub(super) allow: bool,
    /// The sending computer's signature over all of the above and the worker's key, in hex.
    #[serde(default)]
    pub(super) signature: String,
}

/// What is signed: each field with its length, so that none can run into the next.
fn signed_fields(decision: &Decision, worker: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for field in [
        decision.task_id.as_bytes(),
        &decision.epoch.to_be_bytes(),
        decision.call_id.as_bytes(),
        decision.digest.as_bytes(),
        &[u8::from(decision.allow)],
        worker,
    ] {
        out.extend_from_slice(&(field.len() as u64).to_be_bytes());
        out.extend_from_slice(field);
    }
    out
}

pub(super) fn hex_bytes<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N {
        return None;
    }
    let mut out = [0; N];
    for (at, byte) in out.iter_mut().enumerate() {
        let pair = std::str::from_utf8(&digits[2 * at..2 * at + 2]).ok()?;
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

/// Signs `decision` for the worker whose channel key is `worker`.
pub(super) fn sign(decision: &mut Decision, key: &RelaySigningKey, worker: &[u8]) {
    let fields = signed_fields(decision, worker);
    let signature = sign::sign(key, SignatureType::PoolDecision, &fields);
    decision.signature = imperium_api::encoding::hex(&signature);
}

/// Whether `decision` is `key`'s answer for this worker.
pub(super) fn signed(decision: &Decision, key: &RelayPublicKey, worker: &[u8]) -> bool {
    let Some(signature) = hex_bytes::<SIGNATURE_LEN>(&decision.signature) else {
        return false;
    };
    let fields = signed_fields(decision, worker);
    sign::verify(key, SignatureType::PoolDecision, &fields, &signature)
}

/// `path` as a pool-relative one with `/` separators; `None` when it leaves the project.
fn relative(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    if path.starts_with('/') || path.starts_with('~') || path.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Why `word` may not be named by a request: it is outside the project, or was left out of it.
fn refused(word: &str, left_out: &[String]) -> Option<&'static str> {
    let Some(path) = relative(word) else {
        return Some("it names a path outside the project");
    };
    let path = path.to_lowercase();
    left_out
        .iter()
        .filter_map(|left| relative(left))
        .map(|left| left.to_lowercase())
        .any(|left| !left.is_empty() && (path == left || path.starts_with(&format!("{left}/"))))
        .then_some("it names a path that was left out of what was sent")
}

/// Whether a request of the worker may be put to this computer's rules at all. `tool` and
/// `arguments` are the worker's, so anything not understood is refused.
pub(super) fn judge(tool: &str, arguments: &Value, left_out: &[String]) -> Result<(), String> {
    let field = |key: &str| arguments.get(key).and_then(Value::as_str);
    let why = match (tool, field("path"), field("command")) {
        ("read_file" | "list_files", Some(path), None) => refused(path, left_out),
        ("run_command", None, Some(command)) => command
            .split(|c: char| c.is_whitespace() || "\"'`;|&<>()=,{}".contains(c))
            .filter(|word| !word.is_empty() && *word != "/dev/null")
            .find_map(|word| refused(word, left_out)),
        _ => Some("it is not a call of a built-in tool"),
    };
    why.map_or(Ok(()), |why| Err(why.to_string()))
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
            signature: String::new(),
        }
    }

    #[test]
    fn a_signature_for_another_digest_task_epoch_call_or_worker_is_refused() {
        let key = RelaySigningKey::generate();
        let mut decision = answer("d");
        sign(&mut decision, &key, b"worker");
        assert!(signed(&decision, &key.public(), b"worker"));
        assert!(!signed(&decision, &key.public(), b"other"));
        assert!(!signed(
            &decision,
            &RelaySigningKey::generate().public(),
            b"worker"
        ));
        for change in [
            (|d: &mut Decision| d.digest = "e".into()) as fn(&mut Decision),
            |d| d.task_id = "u".into(),
            |d| d.epoch = 1,
            |d| d.call_id = "x".into(),
            |d| d.allow = false,
            |d| d.signature = String::new(),
        ] {
            let mut other = decision.clone();
            change(&mut other);
            assert!(!signed(&other, &key.public(), b"worker"));
        }
    }

    #[test]
    fn left_out_and_outside_paths_are_refused_and_each_request_on_its_own() {
        let left = vec![".env".to_string(), "keys/".to_string()];
        let read = |path: &str| judge("read_file", &json!({"path": path}), &left);
        let run = |line: &str| judge("run_command", &json!({"command": line}), &left);
        assert!(read("src/x.rs").is_ok());
        for path in [
            ".env",
            "./.env",
            "keys/id",
            "/etc/passwd",
            "../x",
            "C:\\x",
            "~/x",
        ] {
            assert!(read(path).is_err(), "{path}");
        }
        assert!(run("cat src/x.rs > /dev/null").is_ok());
        assert!(run("cat .env").is_err());
        assert!(run("grep a keys/id|head").is_err());
        assert!(run("cat /etc/passwd").is_err());
        assert!(judge("write_file", &json!({"path": "a"}), &left).is_err());
        assert!(judge("run_command", &json!({"command": "ls", "path": "a"}), &left).is_err());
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
