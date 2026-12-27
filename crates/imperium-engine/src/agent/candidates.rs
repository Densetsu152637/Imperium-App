//! The five candidate tools (`ratio::candidates`): offered only with `ratio.enabled` and
//! `ratio.authored`, and only to an agent that can run no command and start no agent.

use super::*;
use crate::ratio::{BARRED_TOOLS, CANDIDATE_TOOLS, CandidateTargets};
use imperium_protocol::tools as contract;

pub(super) fn candidate_specs() -> [ToolSpec; 5] {
    [
        tool_spec(contract::harness_knobs()),
        tool_spec(contract::propose_overlay()),
        tool_spec(contract::propose_tool()),
        tool_spec(contract::propose_patch()),
        tool_spec(contract::candidate_status()),
    ]
}

pub(super) fn candidate_tool(name: &str) -> Option<&'static str> {
    CANDIDATE_TOOLS.into_iter().find(|tool| *tool == name)
}

struct Targets<'a> {
    harnesses: Option<&'a dyn crate::ratio::SubagentHarnesses>,
    selected: Option<String>,
}

impl CandidateTargets for Targets<'_> {
    fn registry(&self, name: &str) -> Result<Box<dyn ::ratio::Registry>, String> {
        self.harnesses
            .ok_or_else(|| format!("this session takes no candidates of `{name}`"))?
            .candidate_registry(name, self.selected.as_deref())
    }
}

impl Agent {
    /// Whether this agent, whose other tools are `tools`, may be offered the candidate tools.
    pub(super) fn may_propose(&self, tools: &[ToolSpec]) -> bool {
        self.shared.candidates.is_some()
            && self.fork.is_none()
            && !tools.iter().any(|tool| {
                BARRED_TOOLS.contains(&tool.name.as_str())
                    && self.named_refusal(&tool.name).is_none()
            })
    }

    /// `tools`, the delegator's, with the candidate tools an agent file may list besides: a
    /// delegator that runs commands has none of them itself, and [`Self::may_propose`] still
    /// decides whether the named agent is offered them.
    pub(super) fn nameable(&self, mut tools: Vec<String>) -> Vec<String> {
        if self.shared.candidates.is_some() && self.fork.is_none() {
            for tool in CANDIDATE_TOOLS {
                if !tools.iter().any(|name| name == tool) {
                    tools.push(tool.to_owned());
                }
            }
        }
        tools
    }

    /// What answers `meta.evaluate` for this agent's harness.
    pub(super) fn candidate_evaluation(&self) -> Option<crate::ratio::CandidateEvaluation> {
        if self.fork.is_some() || self.shared.candidates.is_none() {
            return None;
        }
        let shared = Arc::clone(&self.shared);
        Some(crate::ratio::CandidateEvaluation(Arc::new(
            move |id| -> crate::ratio::CandidateAnswer {
                let shared = Arc::clone(&shared);
                Box::pin(async move {
                    let candidates = shared.candidates.as_ref().ok_or("candidates are off")?;
                    if let Some(answer) = candidates.evaluation(id) {
                        return Ok::<String, String>(answer);
                    }
                    let name = candidates
                        .stored_name(id)
                        .ok_or("this session proposed no candidate with that handle")?;
                    let harnesses = shared
                        .subagent_harnesses
                        .as_ref()
                        .ok_or("this session evaluates no candidate")?;
                    let answer = harnesses.evaluate_candidate(&name).await?;
                    candidates.keep_evaluation(id, &answer);
                    Ok(answer)
                })
            },
        )))
    }

    pub(super) fn candidate(&self, tool: &str, arguments: &str) -> Result<String, String> {
        if self.labelled | self.shared.labels_of(&self.id) != 0 {
            return Err(
                "this conversation holds labelled (secret) data, so it proposes nothing".into(),
            );
        }
        let off = || "candidates are turned off (ratio.authored)".to_owned();
        let candidates = self.shared.candidates.as_ref().ok_or_else(off)?;
        let harnesses = self.shared.subagent_harnesses.as_deref();
        let selected = self
            .shared
            .ratio_harness
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|harness| harness.program.name.clone());
        let targets = Targets {
            harnesses,
            selected,
        };
        let mut notices = Vec::new();
        let answer = candidates.call(tool, arguments, &targets, &mut notices);
        for message in notices {
            self.emit(SessionEvent::Notice { message });
        }
        answer
    }
}
