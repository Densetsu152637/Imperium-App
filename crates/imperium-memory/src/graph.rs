//! Typed links, validity dates and retrieval keys of memory entries (docs/17-memory.md).
//!
//! All of it is optional. A link kind nobody knows, a date that is not one and a link to an
//! entry that does not exist are ignored, never an error, so an entry without these fields
//! behaves as it always did. Whether an entry is superseded or expired is computed when it is
//! read; no other entry's file is rewritten for it.

use std::collections::HashSet;

use crate::{Entry, Scope};

/// What a link says about its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkKind {
    Supersedes,
    Contradicts,
    DependsOn,
    /// The target is a path or a glob, not an entry.
    AppliesTo,
    /// The target is a session event, `session <id>#<event>`: a reference only, nothing is
    /// read from it.
    DerivedFrom,
    Related,
}

/// The one table of link kinds: their names in files and in tool arguments.
const KINDS: [(LinkKind, &str); 6] = [
    (LinkKind::Supersedes, "supersedes"),
    (LinkKind::Contradicts, "contradicts"),
    (LinkKind::DependsOn, "depends-on"),
    (LinkKind::AppliesTo, "applies-to"),
    (LinkKind::DerivedFrom, "derived-from"),
    (LinkKind::Related, "related"),
];

impl LinkKind {
    pub fn parse(text: &str) -> Option<Self> {
        KINDS
            .iter()
            .find(|(_, name)| *name == text)
            .map(|(kind, _)| *kind)
    }

    pub fn as_str(self) -> &'static str {
        KINDS
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("related", |(_, name)| name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Link {
    pub kind: LinkKind,
    pub target: String,
}

impl Link {
    /// `<kind> <target>` or `<kind>: <target>`; `None` for a kind nobody knows or no target.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let at = text.find([' ', ':'])?;
        let kind = LinkKind::parse(&text[..at])?;
        let target = text[at + 1..].trim().trim_matches(['"', '\'']).trim();
        (!target.is_empty()).then(|| Link {
            kind,
            target: target.to_string(),
        })
    }

    pub fn to_text(&self) -> String {
        format!("{} {}", self.kind.as_str(), self.target)
    }
}

/// The optional fields. In a write, a field left empty keeps what the entry had.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub links: Vec<Link>,
    /// `YYYY-MM-DD`; the creation date when left out.
    pub valid_from: Option<String>,
    /// `YYYY-MM-DD`, the last day the entry holds.
    pub valid_until: Option<String>,
    /// Hand-written by the user; honoured like a `supersedes` link to this entry.
    pub superseded_by: Option<String>,
    /// Short retrieval keys, weighted like the description.
    pub keywords: Vec<String>,
}

impl Meta {
    pub fn is_empty(&self) -> bool {
        *self == Meta::default()
    }

    /// Takes the field `key`; false when the key is none of these fields.
    pub(crate) fn set(&mut self, key: &str, value: &str) -> bool {
        let value = value.trim();
        let filled = || (!value.is_empty()).then(|| value.to_string());
        match key {
            "valid-from" => self.valid_from = date(value),
            "valid-until" => self.valid_until = date(value),
            "superseded-by" => self.superseded_by = filled(),
            "keywords" => self.keywords = keywords(value),
            "links" => self.links.extend(value.split(',').filter_map(Link::parse)),
            _ => return false,
        }
        true
    }

    /// An environment section's `Links:` line: `;`-separated parts, each a link or one of the
    /// other fields as `<key> <value>` or `<key>: <value>`.
    pub(crate) fn from_line(line: &str) -> Self {
        let mut meta = Meta::default();
        let Some(rest) = line.trim().strip_prefix(LINE_PREFIX) else {
            return meta;
        };
        for part in rest.split(';').map(str::trim) {
            if let Some(link) = Link::parse(part) {
                meta.links.push(link);
            } else if let Some((key, value)) = part.split_once([':', ' ']) {
                meta.set(key, value.trim_start_matches(':'));
            }
        }
        meta
    }

    /// The `Links:` line that says this; empty when there is nothing to say.
    pub fn to_line(&self) -> String {
        let mut parts: Vec<String> = self.links.iter().map(Link::to_text).collect();
        for (key, value) in [
            ("valid-from", &self.valid_from),
            ("valid-until", &self.valid_until),
            ("superseded-by", &self.superseded_by),
        ] {
            if let Some(value) = value {
                parts.push(format!("{key}: {value}"));
            }
        }
        if !self.keywords.is_empty() {
            parts.push(format!("keywords: {}", self.keywords.join(", ")));
        }
        if parts.is_empty() {
            return String::new();
        }
        let line = parts.join("; ").replace(['\r', '\n'], " ");
        format!("{LINE_PREFIX} {line}")
    }

    /// The old fields with the non-empty ones of `new` in their place.
    pub(crate) fn merged(mut self, new: &Meta) -> Self {
        if !new.links.is_empty() {
            self.links = new.links.clone();
        }
        for (old, new) in [
            (&mut self.valid_from, &new.valid_from),
            (&mut self.valid_until, &new.valid_until),
            (&mut self.superseded_by, &new.superseded_by),
        ] {
            if new.is_some() {
                old.clone_from(new);
            }
        }
        if !new.keywords.is_empty() {
            self.keywords = new.keywords.clone();
        }
        self
    }
}

pub(crate) const LINE_PREFIX: &str = "Links:";

fn keywords(value: &str) -> Vec<String> {
    value
        .trim_matches(['[', ']'])
        .split(',')
        .map(|word| word.trim().trim_matches(['"', '\'']).to_string())
        .filter(|word| !word.is_empty())
        .collect()
}

/// `text` when it is a `YYYY-MM-DD` date, which orders as text does.
pub fn date(text: &str) -> Option<String> {
    let text = text.trim();
    let digits = |from: usize, to: usize| text.get(from..to)?.parse::<u32>().ok();
    let shaped = text.len() == 10
        && text
            .bytes()
            .enumerate()
            .all(|(at, b)| matches!(at, 4 | 7) && b == b'-' || b.is_ascii_digit());
    let (year, month, day) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    (shaped && (1..=days).contains(&day)).then(|| text.to_string())
}

/// The `[[name]]`s of a body, which count as `related` links.
fn body_links(body: &str) -> impl Iterator<Item = &str> {
    body.split("[[")
        .skip(1)
        .filter_map(|rest| rest.split_once("]]").map(|(name, _)| name.trim()))
        .filter(|name| !name.is_empty() && !name.contains('\n'))
}

/// Every link of `entry`, those of its body included.
pub fn links(entry: &Entry) -> Vec<Link> {
    let mut links = entry.meta.links.clone();
    links.extend(body_links(&entry.body).map(|name| Link {
        kind: LinkKind::Related,
        target: name.to_string(),
    }));
    links
}

/// Why an entry no longer holds on a day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outdated {
    Superseded(String),
    Expired(String),
    NotYet(String),
}

impl std::fmt::Display for Outdated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Outdated::Superseded(by) => write!(f, "superseded by {by}"),
            Outdated::Expired(on) => write!(f, "expired after {on}"),
            Outdated::NotYet(from) => write!(f, "valid from {from}"),
        }
    }
}

fn valid_from(entry: &Entry) -> Option<String> {
    entry
        .meta
        .valid_from
        .clone()
        .or_else(|| date(&entry.created))
}

/// Whether `newer` may hide `older`: an entry supersedes within its own scope, and a global one
/// anywhere. An environment's entry never hides a global one.
fn may_hide(newer: &Entry, older: &Entry) -> bool {
    newer.scope == older.scope || newer.scope == Scope::Global
}

/// The entries that `entries[at]` supersedes on `day`.
fn superseded_by_it<'a>(
    entries: &'a [Entry],
    at: usize,
    day: &'a str,
) -> impl Iterator<Item = usize> + 'a {
    let newer = &entries[at];
    let begun = valid_from(newer).is_none_or(|from| from.as_str() <= day);
    (0..entries.len()).filter(move |&other| {
        let older = &entries[other];
        begun
            && other != at
            && may_hide(newer, older)
            && newer
                .meta
                .links
                .iter()
                .any(|link| link.kind == LinkKind::Supersedes && link.target == older.name)
    })
}

/// Whether following `supersedes` links from `from` leads to `to`.
fn reaches(entries: &[Entry], from: usize, to: usize, day: &str) -> bool {
    let mut seen = HashSet::new();
    let mut open = vec![from];
    while let Some(at) = open.pop() {
        for next in superseded_by_it(entries, at, day) {
            if next == to {
                return true;
            }
            if seen.insert(next) {
                open.push(next);
            }
        }
    }
    false
}

/// For each of `entries` (both scopes together), why it does not hold on `day`, if it does not.
/// A `supersedes` loop supersedes nothing and is logged.
pub fn outdated(entries: &[Entry], day: &str) -> Vec<Option<Outdated>> {
    let mut found: Vec<Option<Outdated>> = entries
        .iter()
        .map(|entry| {
            if let Some(by) = &entry.meta.superseded_by {
                return Some(Outdated::Superseded(by.clone()));
            }
            if let Some(until) = &entry.meta.valid_until
                && until.as_str() < day
            {
                return Some(Outdated::Expired(until.clone()));
            }
            valid_from(entry)
                .filter(|from| from.as_str() > day)
                .map(Outdated::NotYet)
        })
        .collect();
    for at in 0..entries.len() {
        for older in superseded_by_it(entries, at, day) {
            if reaches(entries, older, at, day) {
                tracing::warn!(
                    memory = %entries[at].name,
                    "a supersedes loop between memories is ignored"
                );
            } else {
                found[older] = Some(Outdated::Superseded(entries[at].name.clone()));
            }
        }
    }
    found
}

/// Those of `entries` that hold on `day`.
pub fn current(entries: Vec<Entry>, day: &str) -> Vec<Entry> {
    let outdated = outdated(&entries, day);
    entries
        .into_iter()
        .zip(outdated)
        .filter_map(|(entry, outdated)| outdated.is_none().then_some(entry))
        .collect()
}

/// Those of `pool` that match `query` by its terms, best first.
pub fn search(pool: &[Entry], query: &str, limit: usize) -> Vec<Entry> {
    let mut scored: Vec<(f64, &Entry)> = crate::score(pool, query)
        .into_iter()
        .zip(pool)
        .filter(|(score, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let chosen = scored.into_iter().take(limit).map(|(_, e)| e.clone());
    with_contradictions(chosen.collect(), pool)
}

/// Adds to `chosen` the other side of every `contradicts` pair it holds one side of, right after
/// it, from `pool` (the entries that hold, so nothing outdated or filtered out comes back).
pub fn with_contradictions(chosen: Vec<Entry>, pool: &[Entry]) -> Vec<Entry> {
    let contradicts = |a: &Entry, b: &Entry| {
        a.meta
            .links
            .iter()
            .any(|link| link.kind == LinkKind::Contradicts && link.target == b.name)
    };
    let same = |a: &Entry, b: &Entry| a.name == b.name && a.scope == b.scope;
    let mut out: Vec<Entry> = Vec::new();
    for entry in chosen {
        if out.iter().any(|had| same(had, &entry)) {
            continue;
        }
        let partners: Vec<&Entry> = pool
            .iter()
            .filter(|other| !same(other, &entry))
            .filter(|other| contradicts(&entry, other) || contradicts(other, &entry))
            .collect();
        out.push(entry);
        for partner in partners {
            if !out.iter().any(|had| same(had, partner)) {
                out.push(partner.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, scope: Scope, line: &str) -> Entry {
        let mut entry =
            crate::environment::entries(&format!("## {name}\n_d (project)_\n{line}\n\nbody\n"))
                .remove(0);
        entry.scope = scope;
        entry
    }

    #[test]
    fn supersession_expiry_loops_and_scopes() {
        let all = [
            entry("old", Scope::Global, ""),
            entry(
                "new",
                Scope::Global,
                "Links: supersedes old; frobs x; supersedes gone",
            ),
            entry("past", Scope::Global, "Links: valid-until: 2026-01-01"),
            entry("bad-date", Scope::Global, "Links: valid-until: soon"),
            entry("a", Scope::Global, "Links: supersedes b"),
            entry("b", Scope::Global, "Links: supersedes a"),
            entry("global", Scope::Global, ""),
            entry("env", Scope::Environment, "Links: supersedes global"),
        ];
        let names: Vec<String> = current(all.to_vec(), "2026-06-01")
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["new", "bad-date", "a", "b", "global", "env"]);
        assert_eq!(
            outdated(&all, "2026-06-01")[0],
            Some(Outdated::Superseded("new".into()))
        );
    }

    #[test]
    fn contradictions_come_together() {
        let pool = [
            entry("tabs", Scope::Global, "Links: contradicts spaces"),
            entry("spaces", Scope::Global, ""),
        ];
        let out = with_contradictions(vec![pool[1].clone()], &pool);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].name, "tabs");
    }

    #[test]
    fn a_line_round_trips() {
        let line = "Links: related a; valid-until: 2027-02-28; keywords: x, y";
        assert_eq!(Meta::from_line(line).to_line(), line);
        assert_eq!(date("2027-02-29"), None);
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;
    use crate::{NewEntry, Store};

    #[test]
    fn the_fields_and_unknown_keys_survive_edits_and_resaves() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let new = |name: &str, body: &str| NewEntry {
            name: name.into(),
            description: "d".into(),
            kind: "project".into(),
            scope: Scope::Global,
            body: body.into(),
            source: "test".into(),
        };
        store.save(new("old", "one")).unwrap();
        let meta = Meta {
            links: vec![Link::parse("supersedes old").unwrap()],
            valid_until: date("2099-01-01"),
            keywords: vec!["k".into()],
            ..Meta::default()
        };
        store
            .save_with(new("fresh", "two"), crate::Confidence::Inferred, &meta)
            .unwrap();
        store.edit("fresh", "two", "three", "test").unwrap();
        store.save(new("fresh", "four")).unwrap();
        assert_eq!(store.get("fresh").unwrap().meta, meta);
        let names: Vec<String> = store.current().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["fresh"]);
        assert!(!store.index(1000).contains("- old "));
        assert!(store.get("old").is_some());
    }
}
