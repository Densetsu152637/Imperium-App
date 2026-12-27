//! Decoder and golden-output checker for the standalone fixture format.

use std::collections::BTreeSet;

use super::model::{
    Charge, Control, Disposition, Forecast, ForecastUpdate, Id, Ledger, Node, Producer,
    ProducerBound, Proposal, Receipt, Subject, Transfer,
};

const SCHEMA: &str = "finish-reserve/3";
const TASK: &str = "finish-reserve";
const REVISION: &str = "vectors-3";

/// Verify the full envelope before constructing any ledger state.
pub(super) fn bind(
    text: &'static str,
    digest: &str,
    scenario: Id,
) -> Result<&'static str, &'static str> {
    let actual = ratio_check::hex(&ratio_check::sha256(text.as_bytes()));
    if actual != digest {
        return Err("content digest");
    }
    let (header, body) = text.split_once('\n').ok_or("header missing")?;
    let words = header.split_ascii_whitespace().collect::<Vec<_>>();
    if words != [SCHEMA, TASK, REVISION, scenario] {
        return Err("fixture identity");
    }
    Ok(body)
}

/// Replay the fixture as ordered transitions and compare every observable result.
pub(super) fn replay(text: &'static str, digest: &str, scenario: Id) {
    let mut ledger = Ledger::default();
    let mut now = 0;
    let mut seen = BTreeSet::new();
    let body = bind(text, digest, scenario).expect("fixture content and identity");
    for line in body.lines() {
        let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
        match fields.as_slice() {
            [] => {}
            ["event", ..] => {
                let (input, expected) = line.split_once(" | ").expect("golden output");
                let fields = input.split_ascii_whitespace().collect::<Vec<_>>();
                let ["event", event, tick, ref command @ ..] = *fields.as_slice() else {
                    panic!("event record: {input}");
                };
                assert_eq!(
                    event.split_once('/').map(|(prefix, _)| prefix),
                    Some(scenario)
                );
                assert!(seen.insert(event), "duplicate event {event}");
                let tick = number(tick);
                assert!(tick >= now, "nonmonotone clock at {event}");
                now = tick;
                ledger.advance(now);
                let verdict = apply(&mut ledger, event, now, command);
                assert_eq!(format!("{verdict} {}", ledger.epoch()), expected, "{event}");
            }
            _ => {
                assert!(seen.is_empty(), "setup after events");
                setup(&mut ledger, &fields);
            }
        }
    }
    assert!(!seen.is_empty(), "fixture must exercise a transition");
}

fn setup(ledger: &mut Ledger, fields: &[Id]) {
    match *fields {
        ["node", id, parent, caps, slots, deadline] => ledger.add_node(
            id,
            Node {
                parent: reference(parent),
                caps: vector(caps, limit),
                slots: limit(slots),
                deadline: limit(deadline),
            },
        ),
        ["required", id, node, checks, prompt, answer] => {
            ledger.require(id, node, forecast([checks, prompt, answer]));
        }
        [
            "subject",
            id,
            node,
            required,
            permission,
            target,
            ceiling,
            ticks,
        ] => ledger.add_subject(
            id,
            Subject {
                node,
                requirement: reference(required),
                needs_approval: flag(permission, "approval", "open"),
                producer: producer(target, ceiling, ticks),
            },
        ),
        _ => panic!("unknown setup {fields:?}"),
    }
}

fn apply(ledger: &mut Ledger, event: Id, now: u64, fields: &[Id]) -> String {
    match *fields {
        ["grant", id, subject, held, durations, control] => ledger.grant(
            id,
            Proposal {
                subject,
                held: charge(held),
                durations: (durations != "?").then(|| vector(durations, number)),
                control: controls(control),
            },
            now,
        ),
        ["queue", id] => ledger.leave_queue(id).into(),
        ["approval", id, value] => ledger.approval(id, flag(value, "allow", "deny")).into(),
        ["extend", id, held] => ledger.extend(id, charge(held), now),
        ["send", id] => ledger.send(id, event, now),
        ["cancel", id] => ledger.cancel(id).into(),
        ["missing", id] => ledger.missing(id).into(),
        ["receipt", id, node, send, finished, actual, outcome] => ledger.settle(
            id,
            receipt([node, send, finished, actual, outcome]),
            None,
            now,
        ),
        [
            "receipt-forecast",
            id,
            node,
            send,
            finished,
            actual,
            outcome,
            ref update @ ..,
        ] => {
            let &[target, checks, prompt, answer] = update else {
                panic!("forecast record at {event}");
            };
            let receipt = Receipt {
                forecast: Some(ForecastUpdate {
                    target,
                    forecast: forecast([checks, prompt, answer]),
                }),
                ..receipt([node, send, finished, actual, outcome])
            };
            ledger.settle(id, receipt, None, now)
        }
        [
            "transfer",
            id,
            node,
            send,
            finished,
            actual,
            next,
            subject,
            held,
        ] => ledger.settle(
            id,
            receipt([node, send, finished, actual, "retry"]),
            Some(Transfer {
                attempt: next,
                subject,
                held: charge(held),
            }),
            now,
        ),
        ["forecast", id, checks, prompt, answer] => ledger
            .forecast(id, forecast([checks, prompt, answer]))
            .into(),
        ["ledger", node] => ledger.balances(node),
        ["finish"] => ledger.finish(now).into(),
        _ => panic!("unknown action at {event}: {fields:?}"),
    }
}

fn receipt([node, send, finished, actual, outcome]: [Id; 5]) -> Receipt {
    Receipt {
        node,
        send,
        finished: number(finished),
        actual: charge(actual),
        disposition: match outcome {
            "success" => Disposition::Success,
            "failed" => Disposition::Failed,
            "retry" => Disposition::Retry,
            _ => panic!("unknown receipt outcome {outcome}"),
        },
        forecast: None,
    }
}

fn producer(target: Id, ceiling: Id, ticks: Id) -> Option<Producer> {
    if target == "-" {
        assert_eq!((ceiling, ticks), ("-", "-"), "bound without a producer");
        return None;
    }
    let bound = (ceiling != "?" && ticks != "?").then(|| ProducerBound {
        charge: charge(ceiling),
        ticks: number(ticks),
    });
    Some(Producer { target, bound })
}

fn forecast(parts: [Id; 3]) -> Forecast {
    parts.map(|part| (part != "?").then(|| charge(part)))
}

fn controls(text: &str) -> Control {
    match text {
        "guarded" => Control::Guarded,
        "unguarded" => Control::Unguarded,
        "unsupported" => Control::Unsupported,
        _ => panic!("unknown host control {text}"),
    }
}

fn flag(text: &str, on: &str, off: &str) -> bool {
    assert!(text == on || text == off, "unrecognized flag {text}");
    text == on
}

fn reference(text: Id) -> Option<Id> {
    (text != "-").then_some(text)
}

fn limit(text: &str) -> Option<u64> {
    (text != "-").then(|| number(text))
}

fn charge(text: &str) -> Charge {
    if text == "0" {
        [0; 5]
    } else {
        vector(text, number)
    }
}

fn vector<const N: usize, T>(text: &str, parse: impl FnMut(&str) -> T) -> [T; N] {
    let fields: [&str; N] = text
        .split(',')
        .collect::<Vec<_>>()
        .try_into()
        .expect("wrong vector length");
    fields.map(parse)
}

fn number(text: &str) -> u64 {
    text.parse().expect("invalid unsigned fixture number")
}
