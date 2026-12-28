//! A simulated receiver that holds drafts back until the reopened review clears them. Nothing
//! buffered is readable by an observer or by history.

use std::collections::BTreeSet;

use super::digest;

#[derive(Clone, Copy)]
struct Host {
    steering: bool,
    buffering: bool,
}

impl Host {
    fn may_go_live(self) -> bool {
        self.steering && self.buffering
    }
}

struct Draft {
    bytes: String,
    /// What the review saw.
    reviewed: String,
    support: &'static str,
    revision: u64,
    approval: u64,
}

struct Receiver {
    revision: u64,
    /// Bumped by every revocation, so restoring permission does not revive an old approval.
    approval: u64,
    approved: bool,
    policy: bool,
    support: BTreeSet<&'static str>,
    buffer: Vec<Draft>,
    steering: Vec<&'static str>,
    /// All that any observer or history can read.
    delivered: Vec<String>,
}

impl Receiver {
    fn new() -> Self {
        Self {
            revision: 1,
            approval: 1,
            approved: true,
            policy: true,
            support: BTreeSet::from(["test-run"]),
            buffer: Vec::new(),
            steering: Vec::new(),
            delivered: Vec::new(),
        }
    }

    fn draft(&mut self, bytes: &str) {
        self.buffer.push(Draft {
            bytes: bytes.into(),
            reviewed: digest(bytes.as_bytes()),
            support: "test-run",
            revision: self.revision,
            approval: self.approval,
        });
    }

    fn steer(&mut self, message: &'static str) {
        self.steering.push(message);
        self.revision += 1;
    }

    fn revoke(&mut self) {
        self.approved = false;
        self.approval += 1;
    }

    fn restore(&mut self) {
        self.approved = true;
    }

    /// Every condition is rechecked in the same step that publishes. A refused draft is dropped.
    fn deliver(&mut self) -> bool {
        let Some(draft) = self.buffer.pop() else {
            return false;
        };
        let fresh = draft.reviewed == digest(draft.bytes.as_bytes())
            && self.support.contains(draft.support)
            && self.policy
            && self.approved
            && draft.approval == self.approval
            && draft.revision == self.revision;
        if fresh {
            self.delivered.push(draft.bytes);
        }
        fresh
    }
}

#[test]
fn a_draft_stays_unseen_until_it_is_delivered_once() {
    let mut receiver = Receiver::new();
    receiver.draft("answer");
    assert!(receiver.delivered.is_empty());
    assert!(receiver.deliver());
    assert!(!receiver.deliver());
    assert_eq!(receiver.delivered, ["answer"]);
}

#[test]
fn stale_or_changed_drafts_never_reach_anyone() {
    let changes: [fn(&mut Receiver); 6] = [
        |r| r.steer("also cover the empty input"),
        |r| r.buffer[0].bytes.push('!'),
        |r| r.support.clear(),
        |r| r.policy = false,
        Receiver::revoke,
        // Revoked, restored and only then delivered.
        |r| {
            r.revoke();
            r.restore();
        },
    ];
    for change in changes {
        let mut receiver = Receiver::new();
        receiver.draft("answer");
        change(&mut receiver);
        assert!(!receiver.deliver());
        assert!(receiver.delivered.is_empty());
    }
}

#[test]
fn steering_survives_the_reopened_review() {
    let mut receiver = Receiver::new();
    receiver.draft("old");
    receiver.steer("use the new name");
    assert!(!receiver.deliver());
    receiver.draft("new");
    assert!(receiver.deliver());
    assert_eq!(receiver.steering, ["use the new name"]);
    assert_eq!(receiver.delivered, ["new"]);
}

#[test]
fn a_host_without_steering_or_buffering_is_barred() {
    for (steering, buffering, live) in [
        (false, true, false),
        (true, false, false),
        (false, false, false),
        (true, true, true),
    ] {
        let host = Host {
            steering,
            buffering,
        };
        assert_eq!(host.may_go_live(), live);
    }
}
