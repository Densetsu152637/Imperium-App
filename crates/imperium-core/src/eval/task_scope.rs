//! The context figures of an evaluation run that set the `task_scope` flag
//! ([`EvalTaskScope`]), counted from the session's events. Token totals come from the ledger.

use std::collections::{BTreeMap, BTreeSet};

use imperium_protocol::methods::EvalTaskScope;
use imperium_protocol::session::{AgentEvent, SessionEvent};

/// The tools that only read: the same call again after material left the conversation is a
/// re-fetch.
const READS: [&str; 6] = [
    "read_file",
    "grep",
    "glob",
    "list_dir",
    "web_fetch",
    "web_search",
];

#[derive(Debug, Default)]
pub(crate) struct Tally {
    /// `on` or `off` when the run set the flag; `None`: nothing is reported.
    mode: Option<&'static str>,
    /// The root agent's prompt size at each of its model calls.
    context: Vec<u64>,
    compactions: u64,
    recalls: u64,
    refetches: u64,
    culled_calls: u64,
    fallbacks: BTreeMap<String, u32>,
    /// The root's reads so far (tool and arguments), and those made before material last left
    /// its conversation.
    reads: BTreeSet<(String, String)>,
    removed: BTreeSet<(String, String)>,
}

impl Tally {
    pub(crate) fn new(mode: Option<&'static str>) -> Self {
        Tally {
            mode,
            ..Tally::default()
        }
    }

    /// Takes in one event; `root` says it is the root agent's.
    pub(crate) fn observe(&mut self, event: &AgentEvent, root: bool) {
        match &event.event {
            SessionEvent::ContextBreakdown {
                categories,
                prompt_tokens,
                ..
            } if root => {
                // A provider that reports no usage: the counted parts.
                let counted = || {
                    let sum: i64 = categories.iter().map(|c| c.tokens).sum();
                    u64::try_from(sum).unwrap_or(0)
                };
                self.context.push(prompt_tokens.unwrap_or_else(counted));
            }
            SessionEvent::ToolStarted {
                tool, arguments, ..
            } if root && READS.contains(&tool.as_str()) => {
                if let Some(arguments) = arguments {
                    let key = (tool.clone(), arguments.clone());
                    if self.removed.remove(&key) {
                        self.refetches += 1;
                    }
                    self.reads.insert(key);
                }
            }
            SessionEvent::ContextCompacted { .. } => {
                self.compactions += 1;
                if root {
                    self.left();
                }
            }
            SessionEvent::ScopeClosed { ejected_tokens, .. } if root && *ejected_tokens > 0 => {
                self.left();
            }
            SessionEvent::ItemsCulled {
                dropped, indexed, ..
            } => {
                self.culled_calls += u64::from(*dropped) + u64::from(*indexed);
                if root {
                    self.left();
                }
            }
            SessionEvent::ScopeRecalled { .. } => self.recalls += 1,
            SessionEvent::CompactionFallback { reason } => {
                let count = self.fallbacks.entry(reason.clone()).or_default();
                *count = count.saturating_add(1);
            }
            _ => {}
        }
    }

    fn left(&mut self) {
        self.removed.extend(self.reads.iter().cloned());
    }

    /// The report, with the run's token totals; `None` when the flag was not set.
    pub(crate) fn report(&self, prompt_tokens: u64, cached_tokens: u64) -> Option<EvalTaskScope> {
        let mode = self.mode?;
        let mut sorted = self.context.clone();
        sorted.sort_unstable();
        // Nearest rank.
        let p95 = sorted
            .get((sorted.len() * 95).div_ceil(100).saturating_sub(1))
            .copied();
        Some(EvalTaskScope {
            mode: mode.to_string(),
            prompt_tokens,
            cached_tokens,
            compactions: self.compactions,
            peak_context: sorted.last().copied().unwrap_or(0),
            p95_context: p95.unwrap_or(0),
            recalls: self.recalls,
            refetches: self.refetches,
            culled_calls: self.culled_calls,
            fallbacks: self.fallbacks.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(event: serde_json::Value) -> AgentEvent {
        AgentEvent {
            agent_id: "root".into(),
            event: serde_json::from_value(event).unwrap(),
        }
    }

    fn read(path: &str) -> AgentEvent {
        event(serde_json::json!({
            "type": "tool_started", "call_id": "c", "tool": "read_file", "summary": "",
            "arguments": path,
        }))
    }

    #[test]
    fn counts_context_removals_and_rereads() {
        let mut tally = Tally::new(Some("on"));
        for tokens in 1..=20 {
            tally.observe(
                &event(serde_json::json!({
                    "type": "context_breakdown", "model": "m", "context_window": null,
                    "method": "estimated", "categories": [], "prompt_tokens": tokens * 10,
                    "cached_tokens": 0,
                })),
                true,
            );
        }
        tally.observe(&read("a"), true);
        // Read again with nothing removed: not a re-fetch.
        tally.observe(&read("a"), true);
        tally.observe(
            &event(serde_json::json!({
                "type": "items_culled", "dropped": 2, "indexed": 1, "tokens": 9, "reason": "r",
            })),
            true,
        );
        tally.observe(&read("a"), true);
        tally.observe(&read("b"), true);
        let fallback = event(serde_json::json!({"type": "compaction_fallback", "reason": "full"}));
        tally.observe(&fallback, false);
        tally.observe(&fallback, true);

        let report = tally.report(100, 40).unwrap();
        assert_eq!((report.prompt_tokens, report.cached_tokens), (100, 40));
        assert_eq!((report.peak_context, report.p95_context), (200, 190));
        assert_eq!((report.culled_calls, report.refetches), (3, 1));
        assert_eq!(report.fallbacks["full"], 2);
    }

    #[test]
    fn a_run_without_the_flag_reports_nothing() {
        assert!(Tally::new(None).report(1, 1).is_none());
    }
}
