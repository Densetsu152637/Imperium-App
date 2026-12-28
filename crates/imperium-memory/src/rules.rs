//! What an agent's memory write must satisfy, checked before anyone is asked to approve it
//! (docs/17-memory.md). The user's own edits, by hand or with `imperium memory`, are not checked.

use std::collections::HashSet;

use crate::graph::{self, LinkKind};
use crate::{Confidence, Entry, Scope, retrieval};

pub const MAX_KEYWORDS: usize = 10;
pub const MAX_KEYWORD_CHARS: usize = 40;
/// The word overlap (Jaccard) from which a new entry counts as one that is saved already.
const NEAR_DUPLICATE: f64 = 0.6;

/// The rule a write broke.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    pub rule: &'static str,
    pub why: String,
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "refused by the memory rule {}: {}", self.rule, self.why)
    }
}

fn broken(rule: &'static str, why: impl Into<String>) -> Broken {
    Broken {
        rule,
        why: why.into(),
    }
}

/// The rules about the entry's own text, one row each.
type Rule = (&'static str, &'static str, fn(&Entry) -> bool);

const TEXT_RULES: [Rule; 4] = [
    (
        "lesson-why-and-how",
        "a lesson has a **Why:** and a **How to apply:** line",
        |e| {
            e.kind != "lesson"
                || e.body.contains("**Why:**") && e.body.contains("**How to apply:**")
        },
    ),
    (
        "reference-names-a-target",
        "a reference names a URL, a path or a command",
        |e| {
            let text = format!("{} {}", e.description, e.body);
            e.kind != "reference" || text.contains(['/', '\\', '`']) || text.contains(" --")
        },
    ),
    (
        "feedback-has-a-reason",
        "feedback says why (**Why:**, or \"because\")",
        |e| {
            let text = format!("{} {}", e.description, e.body).to_lowercase();
            e.kind != "feedback"
                || ["why", "because", "so that", "since "]
                    .iter()
                    .any(|word| text.contains(word))
        },
    ),
    (
        "keywords-are-few-and-short",
        "at most 10 keywords of at most 40 characters",
        |e| {
            e.meta.keywords.len() <= MAX_KEYWORDS
                && e.meta
                    .keywords
                    .iter()
                    .all(|word| word.chars().count() <= MAX_KEYWORD_CHARS)
        },
    ),
];

/// The text rules `entry` breaks.
pub fn text_rules(entry: &Entry) -> Vec<Broken> {
    TEXT_RULES
        .iter()
        .filter(|(_, _, holds)| !holds(entry))
        .map(|(rule, why, _)| broken(rule, *why))
        .collect()
}

/// What the writer said about entries like the new one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OnDuplicate {
    #[default]
    Unsaid,
    New,
    Supersedes(String),
}

impl OnDuplicate {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "" => Some(Self::Unsaid),
            "new" => Some(Self::New),
            other => {
                let name = other.strip_prefix("supersedes:")?.trim();
                (!name.is_empty()).then(|| Self::Supersedes(name.to_string()))
            }
        }
    }
}

/// An agent's write of `new` (both scopes' entries in `all`). `user_sees` says whether the user
/// is asked about it before it is saved.
pub fn check_write(
    new: &Entry,
    all: &[Entry],
    on_duplicate: &OnDuplicate,
    user_sees: bool,
) -> Result<(), Broken> {
    if let Some(first) = text_rules(new).into_iter().next() {
        return Err(first);
    }
    let visible = |name: &str, hides: bool| {
        all.iter().any(|e| {
            e.name == name && (!hides || e.scope == new.scope || new.scope == Scope::Global)
        })
    };
    for link in &new.meta.links {
        if matches!(link.kind, LinkKind::AppliesTo | LinkKind::DerivedFrom) {
            continue;
        }
        if !visible(&link.target, link.kind == LinkKind::Supersedes) {
            return Err(broken(
                "link-target-exists",
                format!(
                    "there is no memory {:?} this entry may link to",
                    link.target
                ),
            ));
        }
    }
    let superseded: Vec<&str> = new
        .meta
        .links
        .iter()
        .filter(|link| link.kind == LinkKind::Supersedes)
        .map(|link| link.target.as_str())
        .collect();
    let mut open = superseded.clone();
    let mut seen = HashSet::new();
    while let Some(name) = open.pop() {
        if name == new.name {
            return Err(broken(
                "no-supersedes-loop",
                "the entry would supersede itself, directly or through others",
            ));
        }
        if seen.insert(name) {
            open.extend(
                all.iter()
                    .filter(|e| e.name == name)
                    .flat_map(|e| &e.meta.links)
                    .filter(|link| link.kind == LinkKind::Supersedes)
                    .map(|link| link.target.as_str()),
            );
        }
    }
    let confirmed = all.iter().any(|e| {
        e.confidence == Confidence::Confirmed
            && (e.name == new.name && e.scope == new.scope || superseded.contains(&e.name.as_str()))
    });
    if confirmed && !user_sees {
        return Err(broken(
            "confirmed-needs-the-user",
            "a memory the user confirmed is replaced or superseded only with their approval",
        ));
    }
    let exists = all
        .iter()
        .any(|e| e.name == new.name && e.scope == new.scope);
    if !exists && *on_duplicate == OnDuplicate::Unsaid {
        let like: Vec<String> = graph::current(all.to_vec(), &crate::today())
            .iter()
            .filter(|e| !superseded.contains(&e.name.as_str()) && overlap(new, e) >= NEAR_DUPLICATE)
            .map(|e| e.name.clone())
            .collect();
        if !like.is_empty() {
            return Err(broken(
                "no-near-duplicate",
                format!(
                    "like {}; edit it with memory_edit, or declare on_duplicate \"new\" or \
                     \"supersedes:<name>\"",
                    like.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// An edit of an old entry: refused when it breaks a rule the entry kept; a rule it broke
/// already is only reported, in the `Ok` text.
pub fn check_edit(before: &Entry, after: &Entry) -> Result<Option<String>, Broken> {
    let had: HashSet<&str> = text_rules(before).iter().map(|b| b.rule).collect();
    let now = text_rules(after);
    if let Some(new) = now.iter().find(|b| !had.contains(b.rule)) {
        return Err(new.clone());
    }
    Ok((!now.is_empty()).then(|| {
        let rules: Vec<&str> = now.iter().map(|b| b.rule).collect();
        format!(" (note: it still breaks {})", rules.join(", "))
    }))
}

fn overlap(a: &Entry, b: &Entry) -> f64 {
    let words = |e: &Entry| -> HashSet<String> {
        let text = format!("{} {} {}", e.name, e.description, e.meta.keywords.join(" "));
        retrieval::words(&text, 2).into_iter().collect()
    };
    let (a, b) = (words(a), words(b));
    let union = a.union(&b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(&b).count() as f64 / union as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: &str, description: &str, body: &str) -> Entry {
        let mut entry = crate::environment::entries(&format!(
            "## {name}\n_{description} ({kind})_\n\n{body}\n"
        ))
        .remove(0);
        entry.confidence = Confidence::Inferred;
        entry
    }

    #[test]
    fn each_rule_refuses_by_name() {
        let mut old = entry("old", "project", "the build cache setup", "sccache");
        old.confidence = Confidence::Confirmed;
        let rule = |new: &Entry| {
            check_write(new, std::slice::from_ref(&old), &OnDuplicate::Unsaid, false)
                .err()
                .map(|broken| broken.rule)
        };
        let with = |link: &str| {
            let mut new = entry("fresh", "project", "something else", "x");
            new.meta.links.extend(graph::Link::parse(link));
            new
        };
        assert_eq!(
            rule(&entry("l", "lesson", "d", "no")),
            Some("lesson-why-and-how")
        );
        assert_eq!(
            rule(&entry("r", "reference", "d", "no")),
            Some("reference-names-a-target")
        );
        assert_eq!(
            rule(&entry("f", "feedback", "d", "no")),
            Some("feedback-has-a-reason")
        );
        let mut many = entry("k", "project", "d", "x");
        many.meta.keywords = vec!["a".into(); 11];
        assert_eq!(rule(&many), Some("keywords-are-few-and-short"));
        assert_eq!(rule(&with("related gone")), Some("link-target-exists"));
        assert_eq!(
            rule(&with("supersedes old")),
            Some("confirmed-needs-the-user")
        );
        let mut own = entry("old", "project", "d", "x");
        own.meta.links.extend(graph::Link::parse("supersedes old"));
        assert_eq!(rule(&own), Some("no-supersedes-loop"));
        let twin = entry("build-cache", "project", "the build cache setup", "x");
        assert_eq!(rule(&twin), Some("no-near-duplicate"));
        let said = check_write(&twin, std::slice::from_ref(&old), &OnDuplicate::New, false);
        assert_eq!(said, Ok(()));
    }

    #[test]
    fn an_old_broken_entry_stays_editable() {
        let old = entry("l", "lesson", "d", "one");
        let edited = entry("l", "lesson", "d", "two");
        assert!(check_edit(&old, &edited).unwrap().is_some());
        let fine = entry("l", "lesson", "d", "**Why:** a\n**How to apply:** b");
        assert_eq!(
            check_edit(&fine, &edited).unwrap_err().rule,
            "lesson-why-and-how"
        );
    }
}
