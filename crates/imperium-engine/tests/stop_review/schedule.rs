//! Settle the required attempts before admitting one synthetic advisory attempt.

use super::records::{Attempt, Case, Completion, Event, Variant};

#[derive(Default)]
pub(super) struct Queue<'a> {
    pub attempts: Vec<&'a str>,
    pub failed: Vec<&'a str>,
    pub units: u32,
    pub advice_lost: bool,
}

impl<'a> Queue<'a> {
    fn run(&mut self, attempt: &'a Attempt) -> Completion {
        self.attempts.push(&attempt.id);
        self.units += attempt.units;
        attempt.completion
    }

    fn required(&mut self, method: &'a str, attempt: Option<&'a Attempt>) {
        if attempt.is_none_or(|attempt| self.run(attempt) != Completion::Complete) {
            self.failed.push(method);
        }
    }
}

pub(super) fn schedule<'a>(
    case: &'a Case,
    event: &'a Event,
    has_prior: bool,
    variant: Variant,
) -> Queue<'a> {
    let mut queue = Queue::default();
    let mut retries = Vec::new();
    for name in &case.required {
        match event.methods.get(name) {
            Some(method) => match queue.run(&method.first) {
                Completion::Complete => {}
                Completion::Transient => retries.push((name.as_str(), method.retry.as_ref())),
                Completion::Unavailable => queue.failed.push(name),
            },
            None => queue.failed.push(name),
        }
    }
    for (name, retry) in retries {
        queue.required(name, retry);
    }
    if has_prior {
        queue.required("delta", event.delta.as_ref());
    }
    if variant != Variant::Ordinary {
        queue.advice_lost = !queue.failed.is_empty()
            || event
                .advice
                .as_ref()
                .is_none_or(|attempt| queue.run(attempt) != Completion::Complete);
    }
    queue
}
