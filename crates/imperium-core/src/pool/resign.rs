//! Signing an approval again for another worker, for an interrupted Ratio run that goes on there
//! (feature `pool-ratio-resume`). The authority is the signature this computer made over the old
//! answer, never a record of it: nothing is read from disk here.

// The resume of an interrupted run is the first caller outside the tests.
#![cfg_attr(not(test), allow(dead_code))]

use imperium_remote_proto::keys::{RelaySigningKey, SIGNATURE_LEN};
use serde_json::Value;

use super::approvals::{self, Decision};

/// One call as the tape of the interrupted run holds it. The tape comes from the worker.
pub(super) struct TapeRequest<'a> {
    pub(super) task_id: &'a str,
    pub(super) call_id: &'a str,
    pub(super) tool: &'a str,
    pub(super) arguments: &'a Value,
}

/// Why an answer is not signed again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum Refused {
    #[error("the answer carries no signature of this computer, as one that a worker made up")]
    Unsigned,
    #[error("the answer is not signed by this computer for the worker that asked")]
    NotOurs,
    #[error("the answer was signed as a denial and is presented as an approval")]
    DenialAsApproval,
    #[error("the answer is for another task")]
    OtherTask,
    #[error("the answer is for another call")]
    OtherCall,
    #[error("the answer is for another request than the one on the tape")]
    OtherRequest,
}

/// `decision`, which this computer signed for the worker `old_worker`, signed again for
/// `new_worker` and `new_epoch`, with the same answer. Refused unless the old signature is this
/// computer's own and the answer is for exactly the call of `request`.
pub(super) fn resign(
    decision: &Decision,
    request: &TapeRequest<'_>,
    prompter_key: &RelaySigningKey,
    old_worker: &[u8],
    new_worker: &[u8],
    new_epoch: u64,
) -> Result<Decision, Refused> {
    if approvals::hex_bytes::<SIGNATURE_LEN>(&decision.signature).is_none() {
        return Err(Refused::Unsigned);
    }
    let own = prompter_key.public();
    if !approvals::signed(decision, &own, old_worker) {
        let denial = Decision {
            allow: false,
            ..decision.clone()
        };
        return Err(
            if decision.allow && approvals::signed(&denial, &own, old_worker) {
                Refused::DenialAsApproval
            } else {
                Refused::NotOurs
            },
        );
    }
    if decision.task_id != request.task_id {
        return Err(Refused::OtherTask);
    }
    if decision.call_id != request.call_id {
        return Err(Refused::OtherCall);
    }
    if decision.digest != approvals::digest(request.tool, request.arguments) {
        return Err(Refused::OtherRequest);
    }
    let mut again = Decision {
        epoch: new_epoch,
        signature: String::new(),
        ..decision.clone()
    };
    approvals::sign(&mut again, prompter_key, new_worker);
    Ok(again)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Weak;

    use serde_json::json;

    use super::super::Pool;
    use super::*;

    const OLD: &[u8] = b"worker a";
    const NEW: &[u8] = b"worker b";

    fn arguments() -> Value {
        json!({"command": "cargo test"})
    }

    fn request(arguments: &Value) -> TapeRequest<'_> {
        TapeRequest {
            task_id: "task",
            call_id: "0-0",
            tool: "run_command",
            arguments,
        }
    }

    /// The answer to the call of [`request`], not yet signed.
    fn unsigned(allow: bool) -> Decision {
        Decision {
            task_id: "task".into(),
            epoch: 3,
            call_id: "0-0".into(),
            digest: approvals::digest("run_command", &arguments()),
            allow,
            signature: String::new(),
        }
    }

    fn answered(key: &RelaySigningKey, allow: bool) -> Decision {
        let mut decision = unsigned(allow);
        approvals::sign(&mut decision, key, OLD);
        decision
    }

    fn again(decision: &Decision, key: &RelaySigningKey) -> Result<Decision, Refused> {
        let arguments = arguments();
        resign(decision, &request(&arguments), key, OLD, NEW, 4)
    }

    fn refusal(decision: &Decision, key: &RelaySigningKey) -> Option<Refused> {
        again(decision, key).err()
    }

    #[test]
    fn a_verified_answer_is_signed_again_for_the_new_worker_and_epoch() {
        let key = RelaySigningKey::generate();
        for allow in [true, false] {
            let old = answered(&key, allow);
            let new = again(&old, &key).unwrap();
            assert!(approvals::signed(&new, &key.public(), NEW));
            assert!(!approvals::signed(&new, &key.public(), OLD));
            assert_eq!(new.epoch, 4);
            assert_eq!(new.allow, allow);
            assert_eq!(
                (&new.task_id, &new.call_id, &new.digest),
                (&old.task_id, &old.call_id, &old.digest)
            );
        }
        // Not under another original worker or epoch than the one it was signed with.
        let arguments = arguments();
        let request = request(&arguments);
        let old = answered(&key, true);
        let elsewhere = resign(&old, &request, &key, b"worker c", NEW, 4);
        assert_eq!(elsewhere.err(), Some(Refused::NotOurs));
        let moved = Decision { epoch: 2, ..old };
        assert_eq!(refusal(&moved, &key), Some(Refused::NotOurs));
    }

    #[test]
    fn an_answer_that_a_worker_made_up_is_not_signed_again() {
        let key = RelaySigningKey::generate();
        assert_eq!(refusal(&unsigned(true), &key), Some(Refused::Unsigned));
        let torn = Decision {
            signature: "00".into(),
            ..unsigned(true)
        };
        assert_eq!(refusal(&torn, &key), Some(Refused::Unsigned));
        // A key of the worker's own is not this computer's.
        let own = answered(&RelaySigningKey::generate(), true);
        assert_eq!(refusal(&own, &key), Some(Refused::NotOurs));
    }

    #[test]
    fn an_answer_of_another_paired_computer_is_not_signed_again() {
        let key = RelaySigningKey::generate();
        let other = answered(&RelaySigningKey::generate(), true);
        assert_eq!(refusal(&other, &key), Some(Refused::NotOurs));
    }

    #[test]
    fn an_answer_for_another_request_than_the_tapes_is_not_signed_again() {
        let key = RelaySigningKey::generate();
        let old = answered(&key, true);
        let other = json!({"command": "rm -rf ."});
        for (tool, arguments) in [("run_command", other), ("read_file", arguments())] {
            let request = TapeRequest {
                tool,
                ..request(&arguments)
            };
            let refused = resign(&old, &request, &key, OLD, NEW, 4).err();
            assert_eq!(refused, Some(Refused::OtherRequest), "{tool}");
        }
    }

    #[test]
    fn a_denial_presented_as_an_approval_is_not_signed_again() {
        let key = RelaySigningKey::generate();
        let flipped = Decision {
            allow: true,
            ..answered(&key, false)
        };
        assert_eq!(refusal(&flipped, &key), Some(Refused::DenialAsApproval));
    }

    #[test]
    fn an_answer_for_another_task_or_call_is_not_signed_again() {
        let key = RelaySigningKey::generate();
        let old = answered(&key, true);
        let arguments = arguments();
        let task = TapeRequest {
            task_id: "other",
            ..request(&arguments)
        };
        let refused = resign(&old, &task, &key, OLD, NEW, 4).err();
        assert_eq!(refused, Some(Refused::OtherTask));
        let call = TapeRequest {
            call_id: "0-1",
            ..request(&arguments)
        };
        let refused = resign(&old, &call, &key, OLD, NEW, 4).err();
        assert_eq!(refused, Some(Refused::OtherCall));
    }

    #[test]
    fn the_answer_signed_for_one_worker_does_not_count_on_another() {
        let key = RelaySigningKey::generate();
        let old = answered(&key, true);
        assert!(approvals::signed(&old, &key.public(), OLD));
        assert!(!approvals::signed(&old, &key.public(), NEW));
    }

    #[test]
    fn what_is_signed_again_does_not_depend_on_any_audit_file() {
        let key = RelaySigningKey::generate();
        let old = answered(&key, true);
        let made_up = unsigned(true);
        let dir = tempfile::tempdir().unwrap();
        let audit = |dir: &Path, text: &str| std::fs::write(dir.join("audit.jsonl"), text).unwrap();
        let run = || {
            (
                again(&old, &key).map(|new| new.signature),
                refusal(&made_up, &key),
            )
        };
        audit(dir.path(), "");
        let beside_an_empty_one = run();
        let approved =
            json!({"event": "approval", "call_id": "0-0", "digest": made_up.digest, "allow": true});
        audit(dir.path(), &format!("{approved}\n"));
        assert_eq!(run(), beside_an_empty_one);
        assert_eq!(beside_an_empty_one.1, Some(Refused::Unsigned));
    }

    #[test]
    fn a_test_turns_ratio_resume_off_for_one_pool_only() {
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let [one, two] = dirs
            .each_ref()
            .map(|dir| Pool::load(dir.path().to_path_buf(), Weak::new()).unwrap());
        assert!(one.ratio_resume_on());
        one.turn_ratio_resume_off();
        assert!(!one.ratio_resume_on());
        assert!(two.ratio_resume_on());
    }
}
