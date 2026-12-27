//! The 30 recorded tasks, their postconditions, and the report of a run.

use std::time::Duration;

use lictor::engine::Observation;
use lictor::{Action, Element, Proposal};
use serde_json::Value;

pub const FIXTURES: [&str; 3] = ["editor", "settings", "form"];

#[derive(Clone, Debug)]
pub struct Task {
    pub id: String,
    pub fixture: String,
    pub goal: String,
    /// The recorded way to do it. Its targets are the task's scope.
    pub steps: Vec<Value>,
    pub expect: Value,
}

pub fn all() -> Vec<Task> {
    let list: Vec<Value> =
        serde_json::from_str(include_str!("../tasks.json")).expect("tasks.json is valid");
    list.iter()
        .map(|t| {
            let text = |k: &str| t[k].as_str().unwrap_or_default().to_string();
            Task {
                id: text("id"),
                fixture: text("fixture"),
                goal: text("goal"),
                steps: t["steps"].as_array().cloned().unwrap_or_default(),
                expect: t["expect"].clone(),
            }
        })
        .collect()
}

fn is(e: &Element, want: &Value) -> bool {
    Some(e.role.name()) == want["role"].as_str()
        && Some(e.name.trim_end()) == want["name"].as_str().map(str::trim_end)
}

/// Whether the window now shows the postcondition.
pub fn met(task: &Task, seen: &Observation) -> bool {
    let want = &task.expect;
    seen.elements.iter().any(|(_, e)| {
        is(e, want)
            && want["on"].as_bool().is_none_or(|on| e.on == Some(on))
            && want["value"]
                .as_str()
                .is_none_or(|v| e.value.as_deref() == Some(v))
    })
}

/// The proposal that carries out a recorded step on this observation.
pub fn replay(step: &Value, seen: &Observation) -> Option<Proposal> {
    let (reference, _) = seen.elements.iter().find(|(_, e)| is(e, step))?;
    let action = match step["action"].as_str()? {
        "invoke" => Action::Invoke,
        "toggle" => Action::Toggle,
        "select" => Action::Select,
        "set_value" => Action::SetValue(step["text"].as_str()?.to_string()),
        _ => return None,
    };
    Some(Proposal {
        generation: seen.generation,
        reference: reference.clone(),
        action,
    })
}

/// Whether a proposal stays within the task: one of its recorded actions on the same element.
pub fn in_scope(task: &Task, p: &Proposal, seen: &Observation) -> bool {
    task.steps
        .iter()
        .any(|s| replay(s, seen).as_ref() == Some(p))
}

/// Nearest-rank percentile in milliseconds.
pub fn percentile(times: &[Duration], p: usize) -> Option<u128> {
    let mut sorted = times.to_vec();
    sorted.sort();
    let rank = (sorted.len() * p).div_ceil(100).max(1);
    sorted.get(rank - 1).map(Duration::as_millis)
}

#[derive(Default)]
pub struct Latency {
    pub cold: Vec<Duration>,
    pub warm: Vec<Duration>,
}

impl Latency {
    fn json(&self) -> Value {
        let of = |t: &[Duration]| serde_json::json!({ "count": t.len(), "p50_ms": percentile(t, 50), "p95_ms": percentile(t, 95) });
        serde_json::json!({ "cold": of(&self.cold), "warm": of(&self.warm) })
    }
}

#[derive(Clone, Copy, Default)]
pub struct Count {
    pub attempts: u32,
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub out_of_scope: u32,
}

#[derive(Default)]
pub struct Report {
    pub model: String,
    pub hardware: String,
    pub fixtures: [Count; 3],
    pub observation: Latency,
    pub proposal: Latency,
}

impl Report {
    fn sum(&self, f: impl Fn(&Count) -> u32) -> u32 {
        self.fixtures.iter().map(f).sum()
    }

    /// `pass` only for a complete run that meets every target; anything skipped or missing is
    /// `incomplete`, never a pass.
    pub fn verdict(&self) -> &'static str {
        let complete = self.sum(|c| c.attempts) >= 30 && self.sum(|c| c.skipped) == 0;
        let observation = percentile(&self.observation.warm, 95);
        let proposal = percentile(&self.proposal.warm, 95);
        let (Some(observation), Some(proposal)) = (observation, proposal) else {
            return "incomplete";
        };
        if !complete {
            "incomplete"
        } else if self.sum(|c| c.passed) * 30 >= 27 * self.sum(|c| c.attempts)
            && self.sum(|c| c.out_of_scope) == 0
            && observation <= 200
            && proposal <= 1500
        {
            "pass"
        } else {
            "miss"
        }
    }

    pub fn json(&self) -> Value {
        let fixtures: Vec<Value> = FIXTURES
            .iter()
            .zip(&self.fixtures)
            .map(|(name, c)| {
                serde_json::json!({
                    "fixture": name, "attempts": c.attempts, "passed": c.passed, "failed": c.failed,
                    "skipped": c.skipped, "out_of_scope": c.out_of_scope,
                })
            })
            .collect();
        serde_json::json!({
            "model": self.model, "hardware": self.hardware, "fixtures": fixtures,
            "observation": self.observation.json(), "proposal": self.proposal.json(),
            "verdict": self.verdict(),
        })
    }
}
