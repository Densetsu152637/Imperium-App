//! The tool gate of the pinned profiles (`hook_tool`): one more narrowing step ahead of the
//! engine's permission decision, which is taken as it would be without it. An agent is held to
//! its own profile's gate, every delegator's and the session's.

use super::*;
use crate::ratio::{HookKind, PinnedHooks, ProfileHook, ToolVerdict};

/// The most delegators looked at.
const MAX_DEPTH: usize = 64;

/// The strictest of what the gates answered.
fn strictest(verdicts: impl IntoIterator<Item = ToolVerdict>) -> ToolVerdict {
    verdicts
        .into_iter()
        .fold(ToolVerdict::Keep, |held, next| match (held, next) {
            (ToolVerdict::Deny, _) | (_, ToolVerdict::Deny) => ToolVerdict::Deny,
            (ToolVerdict::Hide, _) | (_, ToolVerdict::Hide) => ToolVerdict::Hide,
            _ => ToolVerdict::Keep,
        })
}

impl Agent {
    /// The gates this agent's tools pass. The error says why one that should apply cannot be
    /// had: no tool runs then.
    fn profile_gates(&self) -> Result<Vec<PinnedHooks>, String> {
        let mut harnesses = Vec::new();
        harnesses.extend(lock(&self.shared.ratio_harness).clone());
        let mut at = self.id.clone();
        for _ in 0..MAX_DEPTH {
            if at == ROOT_AGENT {
                break;
            }
            let own = lock(&self.shared.subagent_ratio)
                .get(&at)
                .map(|sub| Arc::clone(&sub.harness));
            match own {
                Some(harness) => harnesses.push(harness),
                None if self.shared.agents.harness(&at).is_some() => {
                    return Err(format!(
                        "the profile of {at} is not kept, so its tool gate cannot be applied"
                    ));
                }
                None => {}
            }
            let Some(parent) = self.shared.agents.summary(&at).and_then(|s| s.parent) else {
                break;
            };
            at = parent;
        }
        Ok(harnesses
            .iter()
            .filter(|harness| harness.program.hooks.defined().contains(&HookKind::Tool))
            // A harness runs only where `ratio.enabled` let it.
            .map(|harness| PinnedHooks::new(&harness.program, true))
            .collect())
    }

    /// Whether any gate applies to this agent's calls.
    pub(super) fn profile_gated(&self) -> bool {
        self.profile_gates().map_or(true, |gates| !gates.is_empty())
    }

    /// Whether `tool` is left out of what the model is offered. Asked once a turn for each
    /// tool; a hidden one stays refused for the turn.
    pub(super) fn profile_hides(&self, tool: &str) -> bool {
        if let Some(hidden) = lock(&self.profile_hidden).get(tool) {
            return *hidden;
        }
        let Ok(gates) = self.profile_gates() else {
            return false;
        };
        if gates.is_empty() {
            return false;
        }
        let hidden =
            strictest(gates.iter().map(|gate| gate.tool(tool, "").value)) == ToolVerdict::Hide;
        lock(&self.profile_hidden).insert(tool.to_string(), hidden);
        hidden
    }

    /// Why the profile refuses this call, if it does. A gate that fails denies it.
    pub(super) fn profile_refusal(&self, tool: &str, arguments: &str) -> Option<String> {
        let gates = match self.profile_gates() {
            Ok(gates) => gates,
            Err(why) => return Some(format!("{tool} was refused: {why}. It did not run.")),
        };
        let hidden = lock(&self.profile_hidden).get(tool) == Some(&true);
        let verdict = strictest(gates.iter().map(|gate| {
            let hooked = gate.tool(tool, arguments);
            if let Some(message) = hooked.notice {
                self.emit(SessionEvent::Notice { message });
            }
            hooked.value
        }));
        (hidden || verdict != ToolVerdict::Keep)
            .then(|| format!("{tool} was refused by the profile's tool gate. It did not run."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [ToolVerdict; 3] = [ToolVerdict::Keep, ToolVerdict::Hide, ToolVerdict::Deny];

    #[test]
    fn no_set_of_verdicts_widens_the_engines_decision() {
        let mut seed = 0x2545_f491_u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize
        };
        for _ in 0..2_000 {
            let verdicts: Vec<ToolVerdict> = (0..next() % 6).map(|_| ALL[next() % 3]).collect();
            for engine_allows in [false, true] {
                let effective = strictest(verdicts.iter().copied()).narrow(engine_allows);
                assert!(!effective || engine_allows, "{verdicts:?}");
                // A subagent's intersection: every gate has to keep the call.
                assert_eq!(
                    effective,
                    engine_allows && verdicts.iter().all(|v| *v == ToolVerdict::Keep),
                    "{verdicts:?}"
                );
            }
        }
    }
}
