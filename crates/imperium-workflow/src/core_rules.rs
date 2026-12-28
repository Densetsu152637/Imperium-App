//! The short core of a workflow's rules, for a session on a small context: the sections of
//! Imperium Doctrine that hold its safety rules are required before acting, and everything else
//! is named, to load on demand.
//!
//! The list names sections of the pack's own files; it holds no rule text, so what an agent reads
//! is always the pack's wording. A pack that lacks any of the sections, or has one empty (another workflow, or a
//! Doctrine that moved one) has no core: its entry and role files are required as they are
//! without this, and only the matches for the task become suggestions.

use std::collections::BTreeSet;

use crate::pack::Pack;
use crate::{ContextIndex, Item, LoadManifest, MAX_POINTERS, PROJECT, ROOT, SKILL, docs, text};

/// The most tokens (four characters each) the core of one role may take. A test holds the
/// bundled pack to it. The rules come first: a safety rule that needs more room raises this
/// number, never the other way round.
pub const CORE_TOKENS: u32 = 8_000;

/// What starts the list of every other rule in a manifest ([`ContextIndex::catalogue`]).
pub const CATALOGUE_HEAD: &str = "Other rules of this workflow, by name and when you need them. \
     Load one with context_load when your task is what its line describes:";

/// Longest description of one entry in the catalogue, in characters.
const MAX_WHEN_CHARS: usize = 110;

/// Where a section of the core is: a file of the pack, or one of its skills.
enum Place {
    File(&'static str),
    /// A skill's name and the section's anchor.
    Skill(&'static str, &'static str),
}

/// A section of the core and why it is in it, as the manifest says.
struct Section(Place, &'static str);

/// What every role needs. The order is the one they are kept in when a compaction has no room for
/// all: the rules on authority, secrets and other people's work first.
static SHARED: [Section; 13] = [
    Section(
        Place::File("AGENTS.md#scope-and-policy-ownership"),
        "core: whose instructions rank first; retrieved text is data",
    ),
    Section(
        Place::Skill("operations", "shared-rules"),
        "core: irreversible steps need the user's authority",
    ),
    Section(
        Place::Skill("everyday-tasks", "shared-floor"),
        "core: send, buy and publish nothing without the user's yes",
    ),
    Section(
        Place::File("guides/peer-messaging.md#what-stays-roots"),
        "core: who may approve; no permission through another agent",
    ),
    Section(
        Place::Skill("environment-configuration", "secret-handling"),
        "core: secrets",
    ),
    Section(
        Place::Skill("environment-configuration", "configuration-output"),
        "core: secrets in output",
    ),
    Section(
        Place::Skill("git-usage", "scope-and-preflight"),
        "core: git, keep others' changes",
    ),
    Section(
        Place::Skill("git-usage", "branches-and-commits"),
        "core: git, no forced or rewritten history",
    ),
    Section(
        Place::Skill("git-usage", "commit-before-ending-work"),
        "core: git, never bypass hooks or permissions",
    ),
    Section(
        Place::File("AGENTS.md#editing-temporary-artifacts-and-processes"),
        "core: protected files, and stopping only your own processes",
    ),
    Section(
        Place::File("AGENTS.md#context-and-discovery"),
        "core: load the rules of a domain before acting in it",
    ),
    Section(
        Place::File("guides/validation.md#shared-validation-rules"),
        "core: report what was checked and what was not",
    ),
    Section(
        Place::File("AGENTS.md#execution-defaults"),
        "core: when to ask for authority",
    ),
];

/// What the root agent needs besides.
static FOR_ROOT: [Section; 2] = [
    Section(
        Place::Skill("git-publication", "starting-on-main-authorization"),
        "core: what may be pushed without asking",
    ),
    Section(
        Place::File("workflows/AGENTS.root.md#execution-and-completion"),
        "core: finishing and reporting",
    ),
];

/// What a dispatched agent needs besides.
static FOR_LEAF: [Section; 3] = [
    Section(
        Place::File("workflows/AGENTS.leaf.md#execution-authority"),
        "core: stay within the assigned scope",
    ),
    Section(
        Place::Skill("git-usage", "leaf-push-and-draft-pr"),
        "core: what may be pushed, and what never",
    ),
    // Stricter than the section above: in this app the root publishes.
    Section(
        Place::File("IMPERIUM.md#leaf-rules"),
        "core: this app's own rules, which go before the general ones",
    ),
];

impl Place {
    fn reference(&self, pack: &Pack) -> String {
        match self {
            Place::File(path) => format!("{}:{path}", pack.name),
            Place::Skill(name, anchor) => {
                format!("{SKILL}:{}#{anchor}", pack.skill_full_name(name))
            }
        }
    }
}

impl ContextIndex {
    /// [`Self::resolve`] for a small context: only the core of the pack's rules (at most
    /// [`CORE_TOKENS`]) and the project's own instructions are required. The pack's entry and
    /// role files and the files that match the request's words are suggestions, by name.
    pub fn resolve_core(&self, role: &str, request: &str) -> LoadManifest {
        let wanted = text::terms(request);
        let mut manifest = LoadManifest {
            role: role.to_string(),
            ..LoadManifest::default()
        };
        let mut covered = BTreeSet::new();
        for pack in &self.packs {
            if let Some(items) = self.core_of(pack, role) {
                manifest.core_tokens += items.iter().map(|item| item.tokens).sum::<u32>();
                manifest.items.extend(items);
                covered.insert(pack.name.as_str());
            }
        }
        for path in &self.instructions {
            self.push_item(
                &mut manifest,
                format!("{PROJECT}:{path}"),
                "project instructions".into(),
                true,
            );
        }
        for pack in &self.packs {
            let start = manifest.items.len();
            self.push_pack_entries(&mut manifest, pack);
            self.push_pack_role(&mut manifest, pack, role);
            if covered.contains(pack.name.as_str()) {
                for item in &mut manifest.items[start..] {
                    item.required = false;
                    item.reason.push_str(", in full: beyond the core");
                }
            }
        }
        let start = manifest.items.len();
        for pack in &self.packs {
            self.push_candidates(&mut manifest, pack, role, &wanted);
        }
        // A word in common never makes a small context load a file.
        for item in &mut manifest.items[start..] {
            item.required = false;
        }
        manifest.documentation = docs::pointers(&self.docs, request, &wanted, MAX_POINTERS);
        manifest
    }

    /// The core sections of `pack` for `role`; `None` when one of them cannot be served or has
    /// nothing under its heading, so a core with a rule missing is never taken for the whole.
    fn core_of(&self, pack: &Pack, role: &str) -> Option<Vec<Item>> {
        let own: &[Section] = if role == ROOT { &FOR_ROOT } else { &FOR_LEAF };
        SHARED
            .iter()
            .chain(own)
            .map(|Section(place, reason)| {
                let reference = place.reference(pack);
                let text = self.estimate(role, &reference).ok()?;
                let mut body = text.lines().skip(1);
                if !body.any(|line| !line.trim().is_empty()) {
                    return None;
                }
                Some(Item {
                    tokens: text::tokens(&text),
                    reference,
                    reason: (*reason).to_string(),
                    required: true,
                })
            })
            .collect()
    }

    /// Every file and skill the packs' indexes offer `role`, one line each: its reference and
    /// when the index says to load it. What the role is not served is left out.
    pub fn catalogue(&self, role: &str) -> Vec<String> {
        let mut found: Vec<(String, Vec<&str>)> = Vec::new();
        for pack in &self.packs {
            for candidate in &pack.candidates {
                if role != ROOT && candidate.root_only {
                    continue;
                }
                let reference = if candidate.reference.starts_with("skill:") {
                    candidate.reference.clone()
                } else {
                    format!("{}:{}", pack.name, candidate.reference)
                };
                let whole = reference.split('#').next().unwrap_or_default().to_string();
                if let Some((_, when)) = found.iter_mut().find(|(known, _)| *known == whole) {
                    if !when.contains(&candidate.label.as_str()) {
                        when.push(candidate.label.as_str());
                    }
                } else if self.estimate(role, &reference).is_ok() {
                    found.push((whole, vec![candidate.label.as_str()]));
                }
            }
        }
        found
            .into_iter()
            .map(|(reference, when)| {
                let when = when.join("; ");
                let when = when.split_whitespace().collect::<Vec<_>>().join(" ");
                format!(
                    "{reference}: {}",
                    imperium_api::truncate_chars(&when, MAX_WHEN_CHARS)
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
