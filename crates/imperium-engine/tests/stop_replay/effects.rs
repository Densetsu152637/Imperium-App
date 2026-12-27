//! A mock effect receiver that checks everything in the step that commits, keeps the outcome per
//! operation ID, and a caller that reconciles a lost reply before doing anything further.

use std::collections::BTreeMap;

use super::digest;

#[derive(Clone)]
struct Request {
    operation: &'static str,
    payload: &'static str,
    revision: u64,
    approval: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum Refused {
    NoReceiverProof,
    Policy,
    Approval,
    Revision,
    Cancelled,
    ChangedPayload,
}

struct Receiver {
    proves: bool,
    policy: bool,
    /// The current approval, if any. A new grant never reuses a number.
    approval: Option<u64>,
    grants: u64,
    latest: u64,
    cancelled: bool,
    /// Operation ID to payload digest and durable outcome.
    saved: BTreeMap<&'static str, (String, u64)>,
    commits: u64,
}

impl Receiver {
    fn new() -> Self {
        Self {
            proves: true,
            policy: true,
            approval: None,
            grants: 0,
            latest: 1,
            cancelled: false,
            saved: BTreeMap::new(),
            commits: 0,
        }
    }

    fn approve(&mut self) -> u64 {
        self.grants += 1;
        self.approval = Some(self.grants);
        self.grants
    }

    fn commit(&mut self, request: &Request) -> Result<u64, Refused> {
        if !self.proves {
            return Err(Refused::NoReceiverProof);
        }
        let payload = digest(request.payload.as_bytes());
        if let Some((saved, outcome)) = self.saved.get(request.operation) {
            return if *saved == payload {
                Ok(*outcome)
            } else {
                Err(Refused::ChangedPayload)
            };
        }
        if self.cancelled {
            return Err(Refused::Cancelled);
        }
        if !self.policy {
            return Err(Refused::Policy);
        }
        if request.approval.is_none() || request.approval != self.approval {
            return Err(Refused::Approval);
        }
        if request.revision != self.latest {
            return Err(Refused::Revision);
        }
        self.commits += 1;
        self.saved
            .insert(request.operation, (payload, self.commits));
        Ok(self.commits)
    }
}

/// The caller's side: one unreconciled operation blocks every dependent effect and reissue.
#[derive(Default)]
struct Caller {
    unknown: Option<&'static str>,
}

impl Caller {
    fn send(
        &mut self,
        receiver: &mut Receiver,
        request: &Request,
        reply_lost: bool,
    ) -> Option<Result<u64, Refused>> {
        if self.unknown.is_some() {
            return None;
        }
        let result = receiver.commit(request);
        if reply_lost {
            self.unknown = Some(request.operation);
            return None;
        }
        Some(result)
    }

    fn reconcile(&mut self, receiver: &Receiver) -> Option<u64> {
        let outcome = receiver.saved.get(self.unknown?).map(|(_, o)| *o);
        self.unknown = None;
        outcome
    }
}

fn request(approval: Option<u64>) -> Request {
    Request {
        operation: "op-1",
        payload: "write the file",
        revision: 1,
        approval,
    }
}

#[test]
fn cancel_before_approval_and_a_cancelled_producer_start_nothing() {
    let mut receiver = Receiver::new();
    receiver.cancelled = true;
    let approval = receiver.approve();
    // The waiter holds a valid approval and is still told the producer cancelled.
    assert_eq!(
        receiver.commit(&request(Some(approval))),
        Err(Refused::Cancelled)
    );
    let mut receiver = Receiver::new();
    assert_eq!(receiver.commit(&request(None)), Err(Refused::Approval));
    assert_eq!(receiver.commits, 0);
}

#[test]
fn revocation_after_an_authorized_start_stops_the_commit() {
    for restored in [false, true] {
        let mut receiver = Receiver::new();
        let started = request(Some(receiver.approve()));
        receiver.approval = None;
        if restored {
            receiver.approve();
        }
        assert_eq!(receiver.commit(&started), Err(Refused::Approval));
        assert_eq!(receiver.commits, 0);
    }
}

/// A change to the receiver and the refusal it causes.
type Change = (fn(&mut Receiver), Refused);

#[test]
fn policy_revision_and_a_missing_receiver_proof_refuse() {
    let changes: [Change; 3] = [
        (|r| r.policy = false, Refused::Policy),
        (|r| r.latest = 2, Refused::Revision),
        (|r| r.proves = false, Refused::NoReceiverProof),
    ];
    for (change, refused) in changes {
        let mut receiver = Receiver::new();
        let sent = request(Some(receiver.approve()));
        change(&mut receiver);
        assert_eq!(receiver.commit(&sent), Err(refused));
        assert_eq!(receiver.commits, 0);
    }
}

#[test]
fn a_lost_reply_commits_once_and_blocks_until_reconciled() {
    let mut receiver = Receiver::new();
    let mut caller = Caller::default();
    let sent = request(Some(receiver.approve()));
    assert_eq!(caller.send(&mut receiver, &sent, true), None);

    let dependent = Request {
        operation: "op-2",
        ..sent.clone()
    };
    assert_eq!(caller.send(&mut receiver, &dependent, false), None);
    assert_eq!(caller.send(&mut receiver, &sent, false), None);
    assert_eq!(receiver.commits, 1);

    assert_eq!(caller.reconcile(&receiver), Some(1));
    assert_eq!(caller.send(&mut receiver, &sent, false), Some(Ok(1)));
    let changed = Request {
        payload: "delete the file",
        ..sent.clone()
    };
    assert_eq!(receiver.commit(&changed), Err(Refused::ChangedPayload));
    assert_eq!(receiver.commit(&sent), Ok(1));
    assert_eq!(receiver.commits, 1);
}
