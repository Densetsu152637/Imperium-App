//! A persistent agent's fixed context on a small window: the system prompt, the tool
//! definitions and the load manifest are read by every model call, so where they take more
//! than [`FIXED_SHARE_PERCENT`] of the window the rarely used core tools are deferred and the
//! manifest keeps only its required part. Required rules are never touched here.

use super::*;

/// The largest share of a small window the fixed context should take.
pub(super) const FIXED_SHARE_PERCENT: u64 = 35;

/// How the notice for a fixed context that stays over the share begins. The daemon's agent
/// status reads it and warns (`imperium-core`, `agent_store/status.rs`).
const STILL_OVER: &str = "the fixed context is over its share of the window: ";

impl Agent {
    /// Whether the rarely used core tools are deferred for this agent ([`RARE_CORE_TOOLS`]).
    pub(super) fn is_lean(&self) -> bool {
        self.lean.get().copied().unwrap_or(false)
    }

    /// The window the fixed context is measured against: only a persistent agent that loads
    /// tools on demand on a window known to be small has one.
    fn lean_window(&self) -> Option<u64> {
        if self.id != ROOT_AGENT || !self.shared.long_lived || !self.loading_mode() {
            return None;
        }
        self.known_window(&self.model)
            .filter(|window| *window <= SMALL_CONTEXT_TOKENS)
    }

    /// Tokens of the fixed context: the system prompt and the tools as the next call would
    /// send them, and `manifest`.
    fn fixed_tokens(&self, manifest: Option<&imperium_workflow::LoadManifest>) -> u64 {
        let (_, tools) = self.offered_tools();
        let system = Request {
            messages: self.messages.get(..1).unwrap_or_default(),
            spans: &self.spans,
            tools: &tools,
        }
        .estimate();
        system
            + manifest
                .filter(|manifest| !manifest.is_empty())
                .map_or(0, |manifest| {
                    crate::breakdown::estimate_tokens(&manifest.render())
                })
    }

    /// Keeps the fixed context within its share. The first call (the first request) decides
    /// whether this agent is lean and says what that changed; later manifests are trimmed
    /// the same way.
    pub(super) fn settle_fixed(&self, manifest: Option<&mut imperium_workflow::LoadManifest>) {
        let Some(window) = self.lean_window() else {
            return;
        };
        if self.lean.get() == Some(&false) {
            return;
        }
        let share = window * FIXED_SHARE_PERCENT / 100;
        let first = self.lean.get().is_none();
        let before = self.fixed_tokens(manifest.as_deref());
        if first {
            let _ = self.lean.set(before > share);
        }
        if !self.is_lean() {
            return;
        }
        let mut left_out = Vec::new();
        let mut now = self.fixed_tokens(manifest.as_deref());
        if let Some(manifest) = manifest {
            // Suggestions and documentation first: what was demoted from required stays named.
            if now > share && drop_suggestions(manifest) {
                left_out.push("suggested references and documentation pointers");
                now = self.fixed_tokens(Some(manifest));
            }
            if now > share && !manifest.catalogue.is_empty() {
                manifest.catalogue.clear();
                left_out.push("the list of the workflow's other rules");
                now = self.fixed_tokens(Some(manifest));
            }
        }
        if !first {
            return;
        }
        let mut message = format!(
            "the system prompt, tools and manifest took about {before} tokens of the \
             {window}-token window, so these tools are loaded on demand: {}",
            RARE_CORE_TOOLS.join(", ")
        );
        if !left_out.is_empty() {
            message.push_str(&format!(
                "; left out of the manifest: {}",
                left_out.join(", ")
            ));
        }
        self.emit(SessionEvent::Notice { message });
        if now > share {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "{STILL_OVER}about {now} tokens, more than {FIXED_SHARE_PERCENT}% of the \
                     {window}-token window, because the system prompt, the remaining tools and \
                     the required rules take that much"
                ),
            });
        }
    }
}

/// Leaves out the documentation pointers and the suggestions that were never required.
/// Required items, and those demoted from required ([`imperium_workflow::LoadManifest::fit`]),
/// stay. Returns whether anything was left out.
fn drop_suggestions(manifest: &mut imperium_workflow::LoadManifest) -> bool {
    let count = manifest.items.len();
    let pointed = !manifest.documentation.is_empty();
    let demoted = &manifest.demoted;
    manifest
        .items
        .retain(|item| item.required || demoted.contains(&item.reference));
    manifest.documentation.clear();
    pointed || manifest.items.len() < count
}

#[cfg(test)]
mod tests {
    use imperium_workflow::{Item, LoadManifest};

    fn item(reference: &str, required: bool) -> Item {
        Item {
            reference: reference.into(),
            reason: "test".into(),
            required,
            tokens: 10,
        }
    }

    #[test]
    fn required_and_demoted_items_stay() {
        let mut manifest = LoadManifest {
            items: vec![item("must", true), item("was", false), item("may", false)],
            demoted: vec!["was".into()],
            ..LoadManifest::default()
        };
        assert!(super::drop_suggestions(&mut manifest));
        let kept: Vec<&str> = manifest
            .items
            .iter()
            .map(|item| item.reference.as_str())
            .collect();
        assert_eq!(kept, ["must", "was"]);
        assert!(!super::drop_suggestions(&mut manifest));
    }
}
