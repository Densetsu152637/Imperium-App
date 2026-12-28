//! Ancestor projection and admission. No balance is copied between ledgers.

use std::collections::BTreeMap;

use super::{Attempt, Charge, Deadlines, Forecast, Id, Ledger, Phase, Request, WideCharge};

const RESOURCES: [&str; 5] = ["tokens", "cost", "steps", "model-calls", "tool-calls"];

#[derive(Default)]
struct Balance {
    spent: WideCharge,
    held: WideCharge,
    uncovered: WideCharge,
    active: u128,
    needed: u128,
    unknown: u128,
}

struct Projection {
    skip_attempt: Option<Id>,
    replacing: Option<Id>,
    producers: BTreeMap<Id, Charge>,
}

/// Binding reason for a denied admission.
pub(super) enum Refusal {
    Binding,
    Breach,
    Cap(Id, &'static str),
    Capacity(Id),
    Deadline(Id),
    Denied,
    Forecast(Id),
    ProducerBound(Id),
    ProducerBusy(Id),
    ProducerDrain(Id),
    TooSmall,
    Timing,
    Unguarded,
    Unsupported,
}

impl Refusal {
    pub(super) fn wire(&self) -> String {
        match self {
            Self::Binding => "bad-binding".into(),
            Self::Breach => "denied-breach".into(),
            Self::Cap(node, kind) => format!("denied-cap:{node}:{kind}"),
            Self::Capacity(node) => format!("denied-slots:{node}"),
            Self::Deadline(node) => format!("denied-deadline:{node}"),
            Self::Denied => "approval-denied".into(),
            Self::Forecast(node) => format!("denied-forecast:{node}"),
            Self::ProducerBound(id) => format!("denied-producer-bound:{id}"),
            Self::ProducerBusy(id) => format!("denied-producer-busy:{id}"),
            Self::ProducerDrain(id) => format!("denied-producer-drain:{id}"),
            Self::TooSmall => "denied-reserve".into(),
            Self::Timing => "denied-timing".into(),
            Self::Unguarded => "denied-guard".into(),
            Self::Unsupported => "denied-control".into(),
        }
    }
}

fn add(total: &mut WideCharge, charge: Charge) {
    for (total, amount) in total.iter_mut().zip(charge) {
        *total += u128::from(amount);
    }
}

pub(super) fn forecast_total(forecast: Forecast) -> WideCharge {
    let mut total = WideCharge::default();
    for amount in forecast.into_iter().flatten() {
        add(&mut total, amount);
    }
    total
}

pub(super) fn max_charge(mut total: WideCharge, other: Charge) -> WideCharge {
    for (amount, other) in total.iter_mut().zip(other) {
        *amount = (*amount).max(u128::from(other));
    }
    total
}

pub(super) fn known_within(forecast: Forecast, hold: Charge) -> bool {
    forecast_total(forecast)
        .into_iter()
        .zip(hold)
        .all(|(required, held)| required <= u128::from(held))
}

pub(super) fn covers(forecast: Forecast, hold: Charge) -> bool {
    !forecast.contains(&None) && known_within(forecast, hold)
}

fn amounts_wire(amounts: WideCharge) -> String {
    let [tokens, cost, steps, model, tool] = amounts;
    format!("{tokens},{cost},{steps},{model},{tool}")
}

impl Ledger {
    fn projection(&self, skip_attempt: Option<Id>, replacing: Option<Id>) -> Projection {
        let producers = self
            .attempts
            .iter()
            .filter(|&(&id, attempt)| skip_attempt != Some(id) && attempt.phase.holds())
            .filter_map(|(_, attempt)| {
                let producer = attempt.request.scope.producer?;
                Some((producer.target, producer.bound?.charge))
            })
            .collect();
        Projection {
            skip_attempt,
            replacing,
            producers,
        }
    }

    fn balance(&self, node: Id, projection: &Projection) -> Balance {
        let mut balance = Balance::default();
        for (&id, attempt) in &self.attempts {
            if projection.skip_attempt == Some(id)
                || !self
                    .ancestors(attempt.request.scope.node)
                    .any(|at| at == node)
            {
                continue;
            }
            if let Phase::Settled(receipt) = &attempt.phase {
                add(&mut balance.spent, receipt.actual);
            } else if attempt.phase.holds() {
                add(&mut balance.held, attempt.request.held);
                balance.active += 1;
            }
        }

        let coverage = self.coverage();
        for (&id, required) in &self.requirements {
            if required.done || !self.ancestors(required.node).any(|at| at == node) {
                continue;
            }
            let producer = projection.producers.get(id).copied();
            if producer.is_none() && (projection.replacing == Some(id) || coverage.contains(id)) {
                continue;
            }
            balance.needed += 1;
            if required.forecast.contains(&None) {
                balance.unknown += 1;
            }
            let mut liability = forecast_total(required.forecast);
            if let Some(unresolved) = &required.unresolved {
                for (amount, bound) in liability.iter_mut().zip(unresolved.liability) {
                    *amount = (*amount).max(bound);
                }
            }
            if let Some(bound) = producer {
                liability = max_charge(liability, bound);
            }
            for (uncovered, liability) in balance.uncovered.iter_mut().zip(liability) {
                *uncovered += liability;
            }
        }
        balance
    }

    /// Export actual charges, active holds and outstanding completion liabilities.
    pub(crate) fn balances(&self, node: Id) -> String {
        if !self.nodes.contains_key(node) {
            return "bad-binding".into();
        }
        let balance = self.balance(node, &self.projection(None, None));
        format!(
            "ledger:{}/{}/{}/{}/{}/{}",
            amounts_wire(balance.spent),
            amounts_wire(balance.held),
            amounts_wire(balance.uncovered),
            balance.active,
            balance.needed,
            balance.unknown
        )
    }

    pub(super) fn check(
        &self,
        request: Request,
        skip_attempt: Option<Id>,
        deadlines: Deadlines,
        now: u64,
    ) -> Result<(), Refusal> {
        if self.denied.contains(request.subject) {
            return Err(Refusal::Denied);
        }
        let optional = request.scope.requirement.is_none();
        if optional && self.breach {
            return Err(Refusal::Breach);
        }
        self.check_requirement(request, skip_attempt)?;
        let mut projection = self.projection(skip_attempt, request.scope.requirement);
        let target = self.project_producer(request, deadlines, now, &mut projection)?;

        let source_path = self.ancestors(request.scope.node).collect::<Vec<_>>();
        let target_path =
            target.map(|(node, finish)| (self.ancestors(node).collect::<Vec<_>>(), finish));
        for &node in &source_path {
            let cutoff = target_path
                .as_ref()
                .filter(|(path, _)| path.contains(&node))
                .map_or(deadlines.settlement, |(_, finish)| *finish);
            self.check_node(node, &projection, optional, Some(request.held), cutoff)?;
        }
        if let Some((path, finish)) = target_path {
            for node in path.into_iter().filter(|node| !source_path.contains(node)) {
                self.check_node(node, &projection, optional, None, finish)?;
            }
        }
        Ok(())
    }

    fn project_producer(
        &self,
        request: Request,
        deadlines: Deadlines,
        now: u64,
        projection: &mut Projection,
    ) -> Result<Option<(Id, u64)>, Refusal> {
        let Some(producer) = request.scope.producer else {
            return Ok(None);
        };
        let required = &self.requirements[producer.target];
        if required.done {
            return Err(Refusal::Binding);
        }
        let bound = producer
            .bound
            .ok_or(Refusal::ProducerBound(producer.target))?;
        let start_by = self.replacement_start_by(producer.target, deadlines.settlement, now)?;
        let finish = start_by.checked_add(bound.ticks).ok_or(Refusal::Timing)?;
        if projection
            .producers
            .insert(producer.target, bound.charge)
            .is_some()
        {
            return Err(Refusal::ProducerBusy(producer.target));
        }
        Ok(Some((required.node, finish)))
    }

    fn replacement_start_by(
        &self,
        requirement: Id,
        producer_settlement: u64,
        now: u64,
    ) -> Result<u64, Refusal> {
        // The replacement cannot start until both the producer and prior holds settle.
        let mut start_by = producer_settlement;
        for (_, blocker) in self.blocking_reviews(requirement) {
            let cutoff = blocker.deadlines.settlement;
            if now > cutoff {
                return Err(Refusal::ProducerDrain(requirement));
            }
            start_by = start_by.max(cutoff);
        }
        Ok(start_by)
    }

    fn blocking_reviews(&self, requirement: Id) -> impl Iterator<Item = (&Id, &Attempt)> {
        self.attempts.iter().filter(move |(_, attempt)| {
            attempt.phase.holds() && attempt.request.scope.requirement == Some(requirement)
        })
    }

    fn check_requirement(&self, request: Request, skip_attempt: Option<Id>) -> Result<(), Refusal> {
        let Some(id) = request.scope.requirement else {
            return Ok(());
        };
        let required = self.requirements.get(id).ok_or(Refusal::Binding)?;
        if required.done
            || required.node != request.scope.node
            || self
                .blocking_reviews(id)
                .any(|(&attempt_id, _)| Some(attempt_id) != skip_attempt)
        {
            return Err(Refusal::Binding);
        }
        if required.forecast.contains(&None) {
            return Err(Refusal::Forecast(required.node));
        }
        if !covers(required.forecast, request.held) {
            return Err(Refusal::TooSmall);
        }
        Ok(())
    }

    fn check_node(
        &self,
        node: Id,
        projection: &Projection,
        optional: bool,
        incoming: Option<Charge>,
        cutoff: u64,
    ) -> Result<(), Refusal> {
        let limits = self.nodes[node];
        let balance = self.balance(node, projection);
        if limits.deadline.is_some_and(|deadline| cutoff > deadline) {
            return Err(Refusal::Deadline(node));
        }
        if optional && balance.unknown > 0 {
            return Err(Refusal::Forecast(node));
        }
        let new_slot = u128::from(u8::from(incoming.is_some()));
        if limits
            .slots
            .is_some_and(|slots| balance.active + balance.needed + new_slot > u128::from(slots))
        {
            return Err(Refusal::Capacity(node));
        }
        let incoming = incoming.unwrap_or_default();
        for (index, cap) in limits.caps.into_iter().enumerate() {
            let projected = balance.spent[index]
                + balance.held[index]
                + balance.uncovered[index]
                + u128::from(incoming[index]);
            if cap.is_some_and(|cap| projected > u128::from(cap)) {
                return Err(Refusal::Cap(node, RESOURCES[index]));
            }
        }
        Ok(())
    }
}
