//! Attempt lifecycle. Unknown sends retain their original attempt and slot until reconciled.

use super::budget::{Refusal, covers, known_within};
use super::{
    ApprovalRecord, Attempt, Charge, Control, Deadlines, Dispatch, Disposition, Id, Ledger, Phase,
    Proposal, Receipt, Request, Transfer,
};

struct Settlement {
    source: Request,
    verdict: &'static str,
}

impl Ledger {
    /// Acquire a hold before any simulated queue, approval or send can proceed.
    pub(crate) fn grant(&mut self, id: Id, proposal: Proposal, now: u64) -> String {
        match self.reserve(id, proposal, now) {
            Ok(()) => "granted".into(),
            Err(reason) => reason.wire(),
        }
    }

    fn reserve(&mut self, id: Id, proposal: Proposal, now: u64) -> Result<(), Refusal> {
        let request = Request {
            subject: proposal.subject,
            scope: *self
                .subjects
                .get(proposal.subject)
                .ok_or(Refusal::Binding)?,
            held: proposal.held,
            durations: proposal.durations,
            control: proposal.control,
        };
        if self.denied.contains(request.subject) {
            return Err(Refusal::Denied);
        }
        if self.attempts.contains_key(id) || request.held[3].saturating_add(request.held[4]) > 1 {
            return Err(Refusal::Binding);
        }
        match request.control {
            Control::Guarded => {}
            Control::Unguarded => return Err(Refusal::Unguarded),
            Control::Unsupported => return Err(Refusal::Unsupported),
        }
        let deadlines = request
            .durations
            .and_then(|durations| Deadlines::admit(now, durations))
            .ok_or(Refusal::Timing)?;
        self.check(request, None, deadlines, now)?;
        self.attempts.insert(
            id,
            Attempt {
                request,
                deadlines,
                phase: Phase::Queued,
                approval: ApprovalRecord::Unasked,
            },
        );
        Ok(())
    }

    /// Start the permission phase or continue directly toward dispatch.
    pub(crate) fn leave_queue(&mut self, id: Id) -> &'static str {
        let Some(attempt) = self.attempts.get_mut(id) else {
            return "bad-binding";
        };
        if !matches!(attempt.phase, Phase::Queued) {
            return attempt.phase.unavailable();
        }
        if attempt.request.scope.needs_approval {
            attempt.phase = Phase::Approval;
            attempt.approval = ApprovalRecord::Pending;
            "pending"
        } else {
            attempt.phase = Phase::Ready;
            "ready"
        }
    }

    /// Permission denial leaves an associated requirement uncovered.
    pub(crate) fn approval(&mut self, id: Id, allowed: bool) -> &'static str {
        let Some(attempt) = self.attempts.get_mut(id) else {
            return "bad-binding";
        };
        if attempt.approval == ApprovalRecord::Withdrawn {
            return "withdrawn";
        }
        let subject = attempt.request.subject;
        if self.denied.contains(subject) {
            return "approval-denied";
        }
        if attempt.approval != ApprovalRecord::Pending {
            return attempt.phase.unavailable();
        }
        attempt.approval = ApprovalRecord::Resolved;
        if !allowed {
            self.deny_subject(subject);
            return "approval-denied";
        }
        if !matches!(attempt.phase, Phase::Approval) {
            return attempt.phase.unavailable();
        }
        attempt.phase = Phase::Ready;
        "ready"
    }

    fn deny_subject(&mut self, subject: Id) {
        self.denied.insert(subject);
        let mut released = false;
        for attempt in self.attempts.values_mut() {
            if attempt.request.subject != subject {
                continue;
            }
            match &mut attempt.phase {
                Phase::Queued | Phase::Approval | Phase::Ready => {
                    attempt.phase = Phase::Denied;
                    released = true;
                }
                Phase::Sent(dispatch) => dispatch.invalidated = true,
                Phase::Settled(_) | Phase::Released | Phase::Denied | Phase::Expired => {}
            }
        }
        if released {
            self.epoch += 1;
        }
    }

    /// Refuse an extension without changing the original hold or its clock.
    pub(crate) fn extend(&mut self, id: Id, held: Charge, now: u64) -> String {
        let Some(attempt) = self.attempts.get(&id) else {
            return "bad-binding".into();
        };
        if !matches!(
            attempt.phase,
            Phase::Queued | Phase::Approval | Phase::Ready
        ) {
            return attempt.phase.unavailable().into();
        }
        if held
            .into_iter()
            .zip(attempt.request.held)
            .any(|(next, previous)| next < previous)
            || held[3..] != attempt.request.held[3..]
        {
            return "bad-binding".into();
        }
        let request = Request {
            held,
            ..attempt.request
        };
        if let Err(reason) = self.check(request, Some(id), attempt.deadlines, now) {
            return reason.wire();
        }
        self.attempts.get_mut(id).expect("existing attempt").request = request;
        "extended".into()
    }

    /// Revalidate the hold against forecasts at the physical dispatch boundary.
    pub(crate) fn send(&mut self, id: Id, event: Id, now: u64) -> String {
        let Some(attempt) = self.attempts.get(&id) else {
            return "bad-binding".into();
        };
        if !matches!(attempt.phase, Phase::Ready) {
            return attempt.phase.unavailable().into();
        }
        let request = attempt.request;
        if let Err(reason) = self.check(request, Some(id), attempt.deadlines, now) {
            self.release(id, "superseded");
            return reason.wire();
        }
        self.attempts.get_mut(id).expect("existing attempt").phase = Phase::Sent(Dispatch {
            event,
            at: now,
            cancelled: false,
            missing: false,
            invalidated: false,
        });
        if let Some(producer) = request.scope.producer {
            let bound = producer.bound.expect("admitted producer bound");
            self.defer_forecast(producer.target, bound.charge);
        }
        "sent".into()
    }

    /// Only work proven unsent can release its hold immediately on cancellation.
    pub(crate) fn cancel(&mut self, id: Id) -> &'static str {
        let Some(attempt) = self.attempts.get_mut(id) else {
            return "bad-binding";
        };
        match &mut attempt.phase {
            Phase::Queued | Phase::Approval | Phase::Ready => {
                if attempt.approval == ApprovalRecord::Pending {
                    attempt.approval = ApprovalRecord::Withdrawn;
                }
                self.release(id, "cancelled-unsent")
            }
            Phase::Sent(dispatch) if dispatch.cancelled => "duplicate",
            Phase::Sent(dispatch) => {
                dispatch.cancelled = true;
                "draining"
            }
            phase => phase.unavailable(),
        }
    }

    /// Record loss without guessing whether the provider actually charged.
    pub(crate) fn missing(&mut self, id: Id) -> &'static str {
        let Some(attempt) = self.attempts.get_mut(id) else {
            return "bad-binding";
        };
        let Phase::Sent(dispatch) = &mut attempt.phase else {
            return "wrong-phase";
        };
        if dispatch.missing {
            return "duplicate";
        }
        dispatch.missing = true;
        "uncertain"
    }

    fn release(&mut self, id: Id, verdict: &'static str) -> &'static str {
        self.attempts.get_mut(id).expect("existing attempt").phase = Phase::Released;
        self.epoch += 1;
        verdict
    }

    /// Commit the actual charge and any replacement hold before publishing the release epoch.
    pub(crate) fn settle(
        &mut self,
        id: Id,
        receipt: Receipt,
        transfer: Option<Transfer>,
        now: u64,
    ) -> String {
        let settled = match self.reconcile(id, receipt, now) {
            Ok(settled) => settled,
            Err(verdict) => return verdict.into(),
        };
        let verdict = match transfer {
            Some(next)
                if settled.verdict == "settled" && receipt.disposition == Disposition::Retry =>
            {
                self.transfer(settled.source, next, now)
            }
            _ => settled.verdict.into(),
        };
        self.epoch += 1;
        verdict
    }

    fn transfer(&mut self, source: Request, next: Transfer, now: u64) -> String {
        let Some(scope) = self.subjects.get(next.subject) else {
            return "settled/bad-binding".into();
        };
        if scope.node != source.scope.node
            || scope.requirement.is_none()
            || source
                .scope
                .requirement
                .is_some_and(|id| Some(id) != scope.requirement)
        {
            return "settled/bad-binding".into();
        }
        let proposal = Proposal {
            subject: next.subject,
            held: next.held,
            durations: source.durations,
            control: source.control,
        };
        match self.reserve(next.attempt, proposal, now) {
            Ok(()) => "transferred".into(),
            Err(reason) => format!("settled/{}", reason.wire()),
        }
    }

    // The receipt may arrive late, but its charge is still real.
    fn reconcile(
        &mut self,
        id: Id,
        receipt: Receipt,
        now: u64,
    ) -> Result<Settlement, &'static str> {
        let attempt = self.attempts.get_mut(id).ok_or("bad-binding")?;
        let dispatch = match &attempt.phase {
            Phase::Sent(dispatch) => *dispatch,
            Phase::Settled(prior) if prior.as_ref() == &receipt => return Err("duplicate"),
            Phase::Settled(_) => return Err("bad-binding"),
            phase => return Err(phase.unavailable()),
        };
        let source = attempt.request;
        let held = source.held;
        if receipt.node != source.scope.node
            || receipt.send != dispatch.event
            || receipt.forecast.is_some_and(|update| {
                Some(update.target) != source.scope.producer.map(|producer| producer.target)
            })
            || !(dispatch.at..=now).contains(&receipt.finished)
            || receipt.actual[3] < held[3]
            || receipt.actual[4] < held[4]
        {
            return Err("bad-binding");
        }
        let forecast_overrun =
            receipt
                .forecast
                .zip(source.scope.producer)
                .is_some_and(|(update, producer)| {
                    let bound = producer.bound.expect("admitted producer bound");
                    !known_within(update.forecast, bound.charge)
                });
        let overrun = forecast_overrun
            || receipt.finished > attempt.deadlines.execution
            || now > attempt.deadlines.settlement
            || receipt
                .actual
                .into_iter()
                .zip(held)
                .any(|(used, reserved)| used > reserved);
        attempt.phase = Phase::Settled(Box::new(receipt));
        if let Some(update) = receipt.forecast {
            self.set_forecast(update.target, update.forecast);
        }
        self.breach |= overrun;
        let verdict = if overrun {
            "breach"
        } else if dispatch.cancelled {
            "drained"
        } else if dispatch.invalidated {
            "settled-incomplete"
        } else if receipt.disposition == Disposition::Success
            && let Some(requirement) = source.scope.requirement
        {
            let required = self
                .requirements
                .get_mut(requirement)
                .expect("bound requirement");
            required.done = covers(required.forecast, held);
            if required.done {
                "settled"
            } else {
                "settled-incomplete"
            }
        } else {
            "settled"
        };
        Ok(Settlement { source, verdict })
    }
}
