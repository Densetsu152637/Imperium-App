use std::collections::{BTreeMap, BTreeSet};

use super::freeze::{Freeze, digest};
use super::types::*;

/// The largest trace read, in bytes.
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// The actor of the App's own checks.
const RUNTIME: &str = "runtime";

fn require(holds: bool, rule: &'static str, at: impl ToString) -> Result<(), Refusal> {
    if holds {
        Ok(())
    } else {
        Err(Refusal {
            rule,
            at: at.to_string(),
        })
    }
}

/// Reads one trace and checks it against what was frozen.
///
/// # Errors
///
/// The first rule the trace breaks. A parse error names only its line and column, so nothing of
/// the text reaches a log.
pub fn check(
    json: &str,
    frozen: &Frozen,
    freeze: &Freeze,
    mode: Mode,
) -> Result<(Trace, Accounting), Refusal> {
    require(json.len() <= MAX_BYTES, "the trace is too large", "trace")?;
    let trace: Trace = serde_json::from_str(json).map_err(|e| Refusal {
        rule: "not a trace: unknown, missing or malformed field",
        at: format!("line {} column {}", e.line(), e.column()),
    })?;
    require(
        trace.schema_version == TRACE_VERSION,
        "unknown schema version",
        trace.schema_version,
    )?;
    setup(&trace, frozen, freeze, mode)?;
    let totals = accounting(&trace, frozen)?;
    deliveries(&trace)?;
    require(
        totals == trace.totals,
        "stated totals differ from the trace (lost or twice counted work)",
        "totals",
    )?;
    let live_result = mode == Mode::Evaluation
        && trace
            .scores
            .values()
            .all(|score| matches!(score, Reported::Reported(_)));
    Ok((
        trace,
        Accounting {
            totals,
            live_result,
        },
    ))
}

/// Checks the traces of one evaluation together: every frozen workflow and an unseen family are
/// covered, and no task shares an identity, a reset receipt or a bill with another.
///
/// # Errors
///
/// The first trace or rule that fails.
pub fn check_set(
    traces: &[&str],
    frozen: &Frozen,
    freeze: &Freeze,
    mode: Mode,
) -> Result<Vec<Accounting>, Refusal> {
    let mut outcomes = BTreeSet::new();
    let mut receipts = BTreeSet::new();
    let mut transactions = BTreeSet::new();
    let mut workflows = BTreeSet::new();
    let mut unseen = false;
    let mut all = Vec::new();
    for json in traces {
        let (trace, accounting) = check(json, frozen, freeze, mode)?;
        require(
            outcomes.insert(trace.task.root_outcome_id.clone()),
            "two tasks share a root outcome",
            &trace.task.root_outcome_id,
        )?;
        require(
            receipts.insert(trace.reset.receipt.clone()),
            "state reused across tasks",
            &trace.reset.receipt,
        )?;
        for charge in &trace.charges {
            require(
                transactions.insert(charge.transaction.clone()),
                "one transaction billed to two tasks",
                &charge.transaction,
            )?;
        }
        unseen |= frozen.unseen_families.contains(&trace.task.family);
        workflows.insert(trace.task.workflow.to_string());
        all.push(accounting);
    }
    for workflow in &freeze.workflows {
        require(
            workflows.contains(&workflow.name),
            "a frozen workflow has no trace",
            &workflow.name,
        )?;
    }
    require(unseen, "no unseen family is covered", "set")?;
    Ok(all)
}

/// The fingerprint of `part` under these components: substituting any of them changes it.
fn fingerprint(part: &str, base: &Name, visual: Option<&Visual>) -> String {
    let mut text = format!("{part}\n{base}\n");
    if let Some(v) = visual {
        for name in [&v.preprocessing, &v.encoder, &v.adapter, &v.route] {
            text.push_str(name.as_str());
            text.push('\n');
        }
    }
    digest(text.as_bytes())
}

fn setup(trace: &Trace, frozen: &Frozen, freeze: &Freeze, mode: Mode) -> Result<(), Refusal> {
    let Trace {
        task,
        runtime,
        reset,
        fingerprint: print,
        binding,
        ..
    } = trace;
    let speed = runtime.predicted_per_second;
    require(
        speed.is_finite() && speed > 0.0,
        "predicted_per_second must be a positive number",
        "runtime",
    )?;
    require(
        runtime.profile.name == frozen.profile,
        "another profile",
        &runtime.profile.name,
    )?;
    match mode {
        Mode::Fixture => require(
            trace.origin == Origin::Synthetic
                && !runtime.measured
                && !runtime.gpu
                && !runtime.live_model
                && runtime.downloads == 0,
            "a fixture uses no GPU, download, live model or measured value",
            "runtime",
        )?,
        Mode::Evaluation => require(
            trace.origin == Origin::Live && runtime.measured && runtime.live_model,
            "a synthetic trace or unmeasured speed cannot establish a live result",
            "runtime",
        )?,
    }
    require(
        binding.model == frozen.model && task.checkpoint == frozen.checkpoint,
        "another model or checkpoint",
        &binding.model,
    )?;
    let workflow = freeze
        .workflows
        .iter()
        .find(|w| w.name == task.workflow.as_str());
    require(
        workflow.is_some_and(|w| w.digest == task.workflow_digest.as_str()),
        "not a frozen workflow",
        &task.workflow,
    )?;
    require(
        print.visual == frozen.visual,
        "a visual component was substituted or left out",
        "fingerprint",
    )?;
    require(
        print.runtime.as_str()
            == fingerprint("runtime", &binding.runtime_settings, print.visual.as_ref())
            && print.weights.as_str()
                == fingerprint("weights", &binding.model, print.visual.as_ref()),
        "the runtime or weight fingerprint does not cover what ran",
        "fingerprint",
    )?;
    require(
        task.images == 0 || print.visual.is_some(),
        "images without a visual route",
        "task",
    )?;
    require(
        reset.task_id == task.task_id && reset.reference_index == frozen.reference_index,
        "no reset receipt for this task and reference index",
        &reset.task_id,
    )?;
    require(
        reset.services.is_subset(&frozen.services),
        "an unapproved service",
        "reset",
    )?;
    require(
        trace.scores.keys().eq(frozen.scores.iter()),
        "every score is reported or marked absent",
        "scores",
    )?;
    require(
        trace
            .scores
            .values()
            .all(|s| !matches!(s, Reported::Reported(v) if !v.is_finite())),
        "a score is not a number",
        "scores",
    )?;
    for side in [&trace.capabilities.server, &trace.capabilities.app] {
        require(
            side.keys().eq(frozen.capabilities.iter()),
            "server and App each answer for every capability",
            "capabilities",
        )?;
    }
    Ok(())
}

fn unique<'a, T>(
    items: &'a [T],
    id: impl Fn(&'a T) -> &'a Name,
    rule: &'static str,
) -> Result<BTreeMap<&'a Name, &'a T>, Refusal> {
    let mut map = BTreeMap::new();
    for item in items {
        require(map.insert(id(item), item).is_none(), rule, id(item))?;
    }
    Ok(map)
}

fn add(total: &mut u64, more: u64) -> Result<(), Refusal> {
    *total = total.checked_add(more).ok_or(Refusal {
        rule: "a total overflows",
        at: "totals".into(),
    })?;
    Ok(())
}

/// Walks the attempt tree, its activities and its bills, counting each once.
fn accounting(trace: &Trace, frozen: &Frozen) -> Result<Totals, Refusal> {
    let task = &trace.task;
    require(task.end_ms >= task.start_ms, "time runs backwards", "task")?;
    let attempts = unique(&trace.attempts, |a| &a.id, "an attempt is listed twice")?;
    let activities = unique(&trace.activities, |a| &a.id, "an activity is listed twice")?;
    let charges = unique(&trace.charges, |c| &c.id, "a charge is listed twice")?;
    unique(
        &trace.charges,
        |c| &c.transaction,
        "one allocation or transaction billed twice",
    )?;

    let mut totals = Totals {
        elapsed_ms: task.end_ms - task.start_ms,
        ..Totals::default()
    };
    let mut children: BTreeMap<&Name, u32> = BTreeMap::new();
    let mut worked = BTreeSet::new();
    let mut billed = BTreeSet::new();
    let mut computed = BTreeSet::new();
    for attempt in &trace.attempts {
        require(
            task.start_ms <= attempt.start_ms
                && attempt.start_ms <= attempt.end_ms
                && attempt.end_ms <= task.end_ms,
            "an attempt outside its task",
            &attempt.id,
        )?;
        require(
            attempt.parent.is_some() == (attempt.kind == AttemptKind::Child),
            "a child call has a parent, and only a child call",
            &attempt.id,
        )?;
        if let Some(parent) = &attempt.parent {
            let spawn = activities.get(parent);
            require(
                spawn.is_some_and(|s| {
                    s.attempt != attempt.id
                        && s.start_ms <= attempt.start_ms
                        && attempt.end_ms <= s.end_ms
                }),
                "a child call outside the activity that made it",
                &attempt.id,
            )?;
            *children.entry(parent).or_default() += 1;
        }
        match attempt.kind {
            AttemptKind::First => totals.first_attempts += 1,
            AttemptKind::Repair => totals.repairs += 1,
            AttemptKind::Retry => totals.retries += 1,
            AttemptKind::Child => totals.child_calls += 1,
        }
        match attempt.status {
            Status::Completed => {}
            Status::Error => totals.errors += 1,
            Status::Cancelled => totals.cancellations += 1,
        }
    }
    for activity in &trace.activities {
        let id = &activity.id;
        let attempt = attempts.get(&activity.attempt);
        require(
            attempt.is_some_and(|a| {
                a.start_ms <= activity.start_ms
                    && activity.start_ms <= activity.end_ms
                    && activity.end_ms <= a.end_ms
            }),
            "an activity outside its attempt",
            id,
        )?;
        worked.insert(&activity.attempt);
        require(
            activity.state == trace.reset.receipt,
            "state reused across tasks",
            id,
        )?;
        require(
            children.get(id).copied().unwrap_or(0) == activity.child_calls,
            "a child call is missing from the trace",
            id,
        )?;
        let actor = &activity.actor;
        let approved = match activity.kind {
            ActivityKind::Model | ActivityKind::Planning => *actor == frozen.model,
            ActivityKind::Verification => *actor == frozen.model || actor.as_str() == RUNTIME,
            ActivityKind::Memory | ActivityKind::Retrieval | ActivityKind::Tool => {
                trace.reset.services.contains(actor)
            }
            ActivityKind::Features => frozen
                .visual
                .as_ref()
                .is_some_and(|v| [&v.preprocessing, &v.encoder, &v.adapter].contains(&actor)),
        };
        require(approved, "a hidden or unapproved model or service", id)?;
        require(
            (activity.kind == ActivityKind::Features) == activity.features.is_some(),
            "feature work names its image",
            id,
        )?;
        if let Some(features) = &activity.features {
            // A hit is only good after this task itself computed the image's features.
            if features.cache_hit {
                require(
                    computed.contains(&features.image),
                    "features reused without this task computing them",
                    id,
                )?;
            } else {
                computed.insert(&features.image);
            }
        }
        if matches!(activity.kind, ActivityKind::Model | ActivityKind::Planning) {
            totals.model_calls += 1;
        }
        match &activity.tokens {
            Reported::Reported(tokens) => {
                add(&mut totals.input_tokens, tokens.input)?;
                add(&mut totals.output_tokens, tokens.output)?;
            }
            _ if matches!(activity.kind, ActivityKind::Model | ActivityKind::Planning) => {
                totals.uncounted_calls += 1;
            }
            _ => {}
        }
        require(!activity.charges.is_empty(), "unmetered work", id)?;
        for charge in &activity.charges {
            require(charges.contains_key(charge), "a charge is missing", charge)?;
            billed.insert(charge);
        }
    }
    require(
        computed.len() == task.images as usize,
        "each image's feature work is metered, no more and no less",
        "task",
    )?;
    for attempt in &trace.attempts {
        // Cancelled before any work is the one way an attempt leaves no activity.
        require(
            worked.contains(&attempt.id) || attempt.status == Status::Cancelled,
            "an attempt with no evidence of its work",
            &attempt.id,
        )?;
    }
    for charge in &trace.charges {
        require(
            billed.contains(&charge.id),
            "a charge no activity accounts for",
            &charge.id,
        )?;
        require(charge.quantity > 0, "an empty charge", &charge.id)?;
        require(
            charge.settled_micro_usd <= charge.reserve_micro_usd,
            "settled beyond its reserve",
            &charge.id,
        )?;
        add(&mut totals.settled_micro_usd, charge.settled_micro_usd)?;
        add(&mut totals.actual_micro_usd, charge.actual_micro_usd)?;
    }
    Ok(totals)
}

fn deliveries(trace: &Trace) -> Result<(), Refusal> {
    let attempts: BTreeMap<_, _> = trace.attempts.iter().map(|a| (&a.id, a)).collect();
    let newest = trace.attempts.iter().map(|a| a.revision).max().unwrap_or(0);
    let mut seen = BTreeSet::new();
    let mut receipts = BTreeSet::new();
    let mut delivered = false;
    for row in &trace.deliveries {
        let at = &row.attempt;
        let attempt = attempts.get(at);
        require(
            row.task_id == trace.task.task_id
                && attempt.is_some_and(|a| a.revision == row.revision),
            "a delivery record of another task, attempt or revision",
            at,
        )?;
        require(seen.insert(at), "two delivery records for one attempt", at)?;
        require(
            (!row.offered || row.opportunity) && (!row.used || row.offered),
            "used without an offer, or offered without an opportunity",
            at,
        )?;
        if let Some(answer) = &row.delivered {
            require(!delivered, "delivered twice", at)?;
            delivered = true;
            require(
                attempt.is_some_and(|a| a.status == Status::Completed),
                "delivery of a cancelled or failed attempt",
                at,
            )?;
            require(
                answer.revision == row.revision && answer.revision == newest,
                "stale delivery",
                at,
            )?;
            require(
                row.candidate.as_ref() == Some(&answer.digest),
                "delivered something other than the candidate",
                at,
            )?;
            require(
                !row.checks.is_empty() && !row.lineage.is_empty(),
                "delivered without check coverage and source lineage",
                at,
            )?;
            require(receipts.insert(&answer.receipt), "a receipt used twice", at)?;
        }
        for (index, effect) in row.effects.iter().enumerate() {
            require(
                effect.seq as usize == index,
                "effects out of order or lost",
                at,
            )?;
            require(receipts.insert(&effect.receipt), "a receipt used twice", at)?;
        }
    }
    for attempt in &trace.attempts {
        require(
            attempt.kind == AttemptKind::Child || seen.contains(&attempt.id),
            "an attempt without a delivery record",
            &attempt.id,
        )?;
    }
    Ok(())
}
