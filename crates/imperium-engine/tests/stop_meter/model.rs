//! Single-owner, offline ledger. Each fixture event is one linearization point.

use std::collections::{BTreeMap, BTreeSet};

use self::budget::{covers, forecast_total, known_within, max_charge};

#[path = "model/budget.rs"]
mod budget;
#[path = "model/lifecycle.rs"]
mod lifecycle;

/// A stable fixture identifier.
pub(super) type Id = &'static str;
/// Tokens, cost, steps, model calls and tool calls, in that order.
pub(super) type Charge = [u64; 5];

type WideCharge = [u128; 5];

/// Limits set at one node. A missing limit inherits any limits on the path.
#[derive(Clone, Copy)]
pub(super) struct Node {
    pub(super) parent: Option<Id>,
    pub(super) caps: [Option<u64>; 5],
    pub(super) slots: Option<u64>,
    pub(super) deadline: Option<u64>,
}

/// Required checks, prompt growth and answer space. Each has its own bound.
pub(super) type Forecast = [Option<Charge>; 3];

struct Requirement {
    node: Id,
    forecast: Forecast,
    unresolved: Option<UnresolvedForecast>,
    done: bool,
}

struct UnresolvedForecast {
    liability: WideCharge,
    maximum: Charge,
}

/// Host controls for the simulated work.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Control {
    Guarded,
    Unguarded,
    Unsupported,
}

/// Worst-case ticks in queue, approval, execution and settlement.
pub(super) type Durations = [u64; 4];

/// Frozen host authorization and effect scope, shared by attempts at the same request.
#[derive(Clone, Copy)]
pub(super) struct Subject {
    pub(super) node: Id,
    pub(super) requirement: Option<Id>,
    pub(super) needs_approval: bool,
    pub(super) producer: Option<Producer>,
}

/// A receipt producer and its independently established downstream envelope.
#[derive(Clone, Copy)]
pub(super) struct Producer {
    pub(super) target: Id,
    pub(super) bound: Option<ProducerBound>,
}

/// The maximum additive charge and completion time of the affected requirement.
#[derive(Clone, Copy)]
pub(super) struct ProducerBound {
    pub(super) charge: Charge,
    pub(super) ticks: u64,
}

/// Resources proposed for one physical attempt at a frozen subject.
#[derive(Clone, Copy)]
pub(super) struct Proposal {
    pub(super) subject: Id,
    pub(super) held: Charge,
    pub(super) durations: Option<Durations>,
    pub(super) control: Control,
}

#[derive(Clone, Copy)]
struct Request {
    subject: Id,
    scope: Subject,
    held: Charge,
    durations: Option<Durations>,
    control: Control,
}

/// Absolute limits for each phase, fixed before a hold can be used.
#[derive(Clone, Copy)]
struct Deadlines {
    queue: u64,
    approval: u64,
    execution: u64,
    settlement: u64,
}

impl Deadlines {
    fn admit(now: u64, durations: Durations) -> Option<Self> {
        let [queue, approval, execution, settlement] = durations;
        let queue = now.checked_add(queue)?;
        let approval = queue.checked_add(approval)?;
        let execution = approval.checked_add(execution)?;
        let settlement = execution.checked_add(settlement)?;
        Some(Self {
            queue,
            approval,
            execution,
            settlement,
        })
    }
}

#[derive(Clone, Copy)]
struct Dispatch {
    event: Id,
    at: u64,
    cancelled: bool,
    missing: bool,
    invalidated: bool,
}

/// A provider receipt after the fixture has identified its sending event.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Receipt {
    pub(super) node: Id,
    pub(super) send: Id,
    pub(super) finished: u64,
    pub(super) actual: Charge,
    pub(super) disposition: Disposition,
    pub(super) forecast: Option<ForecastUpdate>,
}

/// A host-observed completion forecast bound to the producing receipt.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct ForecastUpdate {
    pub(super) target: Id,
    pub(super) forecast: Forecast,
}

/// Whether a receipt can complete a requirement or requests a distinct attempt.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Disposition {
    Success,
    Failed,
    Retry,
}

/// The next physical attempt and its explicitly authorized subject.
#[derive(Clone, Copy)]
pub(super) struct Transfer {
    pub(super) attempt: Id,
    pub(super) subject: Id,
    pub(super) held: Charge,
}

enum Phase {
    Queued,
    Approval,
    Ready,
    Sent(Dispatch),
    Settled(Box<Receipt>),
    Released,
    Denied,
    Expired,
}

impl Phase {
    fn holds(&self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Approval | Self::Ready | Self::Sent(_)
        )
    }

    fn unavailable(&self) -> &'static str {
        match self {
            Self::Denied => "approval-denied",
            Self::Expired => "expired",
            _ => "wrong-phase",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ApprovalRecord {
    Unasked,
    Pending,
    Resolved,
    Withdrawn,
}

struct Attempt {
    request: Request,
    deadlines: Deadlines,
    phase: Phase,
    approval: ApprovalRecord,
}

/// The event log owns identities. This ledger derives ancestor balances from attempt records.
#[derive(Default)]
pub(super) struct Ledger {
    nodes: BTreeMap<Id, Node>,
    requirements: BTreeMap<Id, Requirement>,
    subjects: BTreeMap<Id, Subject>,
    denied: BTreeSet<Id>,
    attempts: BTreeMap<Id, Attempt>,
    epoch: u64,
    breach: bool,
}

impl Ledger {
    /// Setup permits a single rooted tree with parents preceding their children.
    pub(super) fn add_node(&mut self, id: Id, node: Node) {
        assert!(!self.nodes.contains_key(id), "duplicate node {id}");
        match node.parent {
            None => assert!(self.nodes.is_empty(), "second root {id}"),
            Some(parent) => assert!(self.nodes.contains_key(parent), "unknown parent {parent}"),
        }
        self.nodes.insert(id, node);
    }

    /// Setup freezes the identity and path of each required review or answer.
    pub(super) fn require(&mut self, id: Id, node: Id, forecast: Forecast) {
        assert!(self.nodes.contains_key(node), "unknown node {node}");
        assert!(
            !self.requirements.contains_key(id),
            "duplicate requirement {id}"
        );
        self.requirements.insert(
            id,
            Requirement {
                node,
                forecast,
                unresolved: None,
                done: false,
            },
        );
    }

    /// Register the stable subject of a grant, its authorization and any forecast it may change.
    pub(super) fn add_subject(&mut self, id: Id, subject: Subject) {
        assert!(
            self.nodes.contains_key(subject.node),
            "unknown subject node"
        );
        if let Some(required) = subject.requirement {
            assert_eq!(
                self.requirements[required].node, subject.node,
                "wrong subject path"
            );
            assert!(
                subject.producer.is_none(),
                "a review cannot change its own scope"
            );
        }
        if let Some(producer) = subject.producer {
            assert!(
                self.requirements.contains_key(producer.target),
                "unknown forecast target"
            );
        }
        assert!(
            self.subjects.insert(id, subject).is_none(),
            "duplicate subject {id}"
        );
    }

    /// Expire proven-unsent work at each event boundary, even without a callback.
    pub(super) fn advance(&mut self, now: u64) {
        let mut released = false;
        for attempt in self.attempts.values_mut() {
            let expired = match &mut attempt.phase {
                Phase::Queued => now > attempt.deadlines.queue,
                Phase::Approval | Phase::Ready => now > attempt.deadlines.approval,
                Phase::Sent(dispatch) => {
                    dispatch.invalidated |= now > attempt.deadlines.settlement;
                    false
                }
                Phase::Settled(_) | Phase::Released | Phase::Denied | Phase::Expired => false,
            };
            if expired {
                attempt.phase = Phase::Expired;
                released = true;
            }
        }
        if released {
            self.epoch += 1;
        }
    }

    /// Apply an independent forecast revision when no producer is active for it.
    pub(super) fn forecast(&mut self, id: Id, forecast: Forecast) -> &'static str {
        let Some(required) = self.requirements.get(id).filter(|required| !required.done) else {
            return "bad-binding";
        };
        if self.attempts.values().any(|attempt| {
            matches!(attempt.phase, Phase::Sent(_))
                && attempt
                    .request
                    .scope
                    .producer
                    .is_some_and(|producer| producer.target == id)
        }) {
            return "forecast-pending";
        }
        if required.forecast == forecast {
            return "duplicate";
        }
        let overrun = required
            .unresolved
            .as_ref()
            .is_some_and(|bound| !known_within(forecast, bound.maximum));
        self.set_forecast(id, forecast);
        self.breach |= overrun;
        self.epoch += 1;
        if overrun {
            "forecast-breach"
        } else {
            "forecast"
        }
    }

    fn set_forecast(&mut self, id: Id, forecast: Forecast) {
        let required = self.requirements.get_mut(id).expect("bound forecast");
        required.forecast = forecast;
        if !forecast.contains(&None) {
            required.unresolved = None;
        }
        for attempt in self.attempts.values_mut() {
            if attempt.request.scope.requirement == Some(id)
                && let Phase::Sent(dispatch) = &mut attempt.phase
            {
                dispatch.invalidated |= !covers(forecast, attempt.request.held);
            }
        }
    }

    fn defer_forecast(&mut self, id: Id, ceiling: Charge) {
        let required = self.requirements.get_mut(id).expect("bound forecast");
        let mut forecast = required.forecast;
        let base = forecast_total(forecast);
        required.unresolved = Some(UnresolvedForecast {
            liability: max_charge(base, ceiling),
            maximum: ceiling,
        });
        forecast[1] = None;
        self.set_forecast(id, forecast);
    }

    /// The release epoch is observable only after each complete transaction.
    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Open requirements and unknown physical outcomes keep the turn incomplete.
    pub(super) fn finish(&self, now: u64) -> &'static str {
        let root_expired = self.nodes.values().any(|node| {
            node.parent.is_none() && node.deadline.is_some_and(|deadline| now > deadline)
        });
        if self.breach
            || root_expired
            || self.attempts.values().any(|attempt| attempt.phase.holds())
            || self.requirements.values().any(|required| !required.done)
        {
            "incomplete"
        } else {
            "complete"
        }
    }

    fn ancestors(&self, node: Id) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(Some(node), |id| self.nodes[id].parent)
    }

    fn coverage(&self) -> BTreeSet<Id> {
        self.attempts
            .values()
            .filter_map(|attempt| {
                let id = attempt.request.scope.requirement?;
                let eligible = match &attempt.phase {
                    Phase::Queued | Phase::Approval | Phase::Ready => true,
                    Phase::Sent(dispatch) => !dispatch.cancelled && !dispatch.invalidated,
                    Phase::Settled(_) | Phase::Released | Phase::Denied | Phase::Expired => false,
                };
                (eligible && covers(self.requirements[id].forecast, attempt.request.held))
                    .then_some(id)
            })
            .collect()
    }
}
