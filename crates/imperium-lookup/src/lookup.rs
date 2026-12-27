//! Several packs behind one call: routing, ranking across packs, passages, `meta`, attribution
//! and the text rendering.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::manifest::PackKind;
use crate::pack::{Hit, OpenOptions, Pack, ScanGuard, Tier};
use crate::query::{KindFilter, QueryPlan, is_path_like};
use crate::text::{EntryId, sanitise, strip};

/// A request, as the tool's arguments.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Request {
    /// Plain text, 1 to 256 characters.
    pub query: String,
    /// Pack names to search; empty searches every installed pack that matches `kind`.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Routing.
    #[serde(default)]
    pub kind: KindFilter,
    /// Passages wanted, 1 to 8 (clamped); the default when absent.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// The `Passage { id, text, source }` shape and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passage {
    /// `<pack>:<version>:<entry-key>#<ordinal>`, the key percent-encoded.
    pub id: String,
    /// The text, ending with a tail naming the pack, licence, licence URL and the trim marker.
    pub text: String,
    /// A short source description.
    pub source: String,
}

/// Data parallel to `passages`: same length, same order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    /// `bm25` (lower is better); 0 for an exact headword hit.
    pub score: f64,
    /// Source page, when the pack has one.
    pub url: Option<String>,
    /// Pack name.
    pub pack: String,
    /// Pack version.
    pub version: String,
    /// Entry kind.
    pub kind: String,
    /// SPDX licence of the pack.
    pub licence: String,
    /// The entry's headword.
    pub headword: String,
    /// The entry's ordinal.
    pub ordinal: i64,
}

/// The result of a call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    /// The query as given (stripped of hostile characters).
    pub query: String,
    /// The passages, best first.
    pub passages: Vec<Passage>,
    /// Parallel to `passages`.
    pub meta: Vec<Meta>,
    /// The attribution line of every pack used. Never cut by the size cap.
    pub attribution: Vec<String>,
    /// A size cap, a sentence cut or the scan cap shortened the result.
    pub truncated: bool,
    /// `name@version` of every pack searched.
    pub packs_searched: Vec<String>,
    /// Packs skipped because reading them failed; the rest of the call went on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    /// Up to 3 near headwords when nothing matched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub did_you_mean: Vec<String>,
}

impl SearchResult {
    /// The text rendering: the passages, then the attribution lines of every pack used. A
    /// miss renders `no entry`.
    pub fn text(&self) -> String {
        if self.passages.is_empty() {
            let mut out = String::from("no entry");
            if !self.did_you_mean.is_empty() {
                out.push_str("\nDid you mean: ");
                out.push_str(&self.did_you_mean.join(", "));
            }
            self.push_notices(&mut out);
            return out;
        }
        let mut out = self
            .passages
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        out.push_str("\n\nAttribution:");
        for line in &self.attribution {
            out.push_str("\n- ");
            out.push_str(line);
        }
        self.push_notices(&mut out);
        out
    }

    fn push_notices(&self, out: &mut String) {
        for notice in &self.notices {
            out.push_str("\nNote: ");
            out.push_str(notice);
        }
    }
}

/// The installed packs, searched as one.
pub struct Lookup {
    packs: Vec<Pack>,
    limits: Limits,
    guard: Arc<ScanGuard>,
}

impl Lookup {
    /// Opens every pack path. Packs sort by name then version, which fixes the tie order.
    pub fn open(paths: &[(PathBuf, OpenOptions)], limits: Limits) -> Result<Self> {
        let guard = ScanGuard::new(limits.clone());
        let mut packs = Vec::with_capacity(paths.len());
        for (path, options) in paths {
            packs.push(Pack::open_with(
                path,
                options,
                Arc::clone(&guard),
                limits.clone(),
            )?);
        }
        packs.sort_by(|a, b| {
            (&a.manifest().name, &a.manifest().version)
                .cmp(&(&b.manifest().name, &b.manifest().version))
        });
        Ok(Self {
            packs,
            limits,
            guard,
        })
    }

    /// Opens what it can: a pack that is missing, fails its pinned hash or is refused is left
    /// out and returned with the reason. With none left the lookup answers with no hits.
    pub fn open_usable(
        paths: &[(PathBuf, OpenOptions)],
        limits: Limits,
    ) -> (Self, Vec<(PathBuf, Error)>) {
        let guard = ScanGuard::new(limits.clone());
        let mut packs = Vec::with_capacity(paths.len());
        let mut refused = Vec::new();
        for (path, options) in paths {
            match Pack::open_with(path, options, Arc::clone(&guard), limits.clone()) {
                Ok(pack) => packs.push(pack),
                Err(error) => refused.push((path.clone(), error)),
            }
        }
        packs.sort_by(|a, b| {
            (&a.manifest().name, &a.manifest().version)
                .cmp(&(&b.manifest().name, &b.manifest().version))
        });
        (
            Self {
                packs,
                limits,
                guard,
            },
            refused,
        )
    }

    /// The packs, in tie order.
    pub fn packs(&self) -> &[Pack] {
        &self.packs
    }

    /// The limits in force.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The guard (its step count after a call is the measured scan).
    pub fn guard(&self) -> &Arc<ScanGuard> {
        &self.guard
    }

    /// Which pack kinds a request searches. `auto` routes a path-like query (`::`, a dot
    /// between names, parentheses) to API packs and anything else to every pack.
    fn wants(&self, request: &Request, pack: &Pack) -> bool {
        let kind_ok = match request.kind {
            KindFilter::Word => pack.is_kind(PackKind::Dictionary),
            KindFilter::Api => pack.is_kind(PackKind::Api),
            KindFilter::Auto => !is_path_like(&request.query) || pack.is_kind(PackKind::Api),
        };
        let m = pack.manifest();
        kind_ok
            && (request.sources.is_empty()
                || request
                    .sources
                    .iter()
                    .any(|s| s == &m.name || *s == format!("{}@{}", m.name, m.version)))
    }

    /// Runs a call.
    pub fn search(&self, request: &Request) -> Result<SearchResult> {
        let chars = request.query.chars().count();
        if request.query.trim().is_empty() {
            return Err(Error::Query("the query is empty".into()));
        }
        if chars > self.limits.max_query_chars {
            return Err(Error::Query(format!(
                "the query is longer than {} characters",
                self.limits.max_query_chars
            )));
        }
        let want = request
            .limit
            .unwrap_or(self.limits.default_limit)
            .clamp(1, self.limits.max_limit);
        let plan = QueryPlan::new(&request.query, self.limits.max_query_tokens);
        let selected: Vec<&Pack> = self
            .packs
            .iter()
            .filter(|p| self.wants(request, p))
            .collect();

        self.guard.arm();
        // (pack index, rank inside the pack's own tier, hit). Scores of different packs are not
        // comparable, so packs merge by rank, not by `bm25`.
        let mut all: Vec<(usize, usize, Hit)> = Vec::new();
        let mut notices: Vec<String> = Vec::new();
        for (idx, pack) in selected.iter().enumerate() {
            if self.guard.tripped() {
                break;
            }
            match pack.search(&plan, want) {
                Ok(found) => {
                    let mut seen = [0usize; 3];
                    for hit in found.hits {
                        let rank = seen[hit.tier as usize];
                        seen[hit.tier as usize] += 1;
                        all.push((idx, rank, hit));
                    }
                }
                Err(_) => notices.push(format!(
                    "{} was skipped after a read error",
                    pack.manifest().name
                )),
            }
        }
        all.sort_by(|(ai, ar, a), (bi, br, b)| {
            a.tier
                .cmp(&b.tier)
                .then(ar.cmp(br))
                .then(ai.cmp(bi))
                .then(a.entry.rowid.cmp(&b.entry.rowid))
        });
        all.truncate(want);

        let mut result = SearchResult {
            query: strip(&request.query),
            passages: Vec::new(),
            meta: Vec::new(),
            attribution: Vec::new(),
            truncated: self.guard.tripped(),
            packs_searched: selected
                .iter()
                .map(|p| format!("{}@{}", p.manifest().name, p.manifest().version))
                .collect(),
            notices,
            did_you_mean: Vec::new(),
        };

        let mut remaining = self.limits.total_chars;
        for (idx, _, hit) in &all {
            let pack = selected[*idx];
            let Some((passage, meta, cut)) = self.shape(pack, hit, remaining) else {
                result.truncated = true;
                break;
            };
            remaining = remaining.saturating_sub(passage.text.chars().count());
            result.truncated |= cut;
            let line = sanitise(&pack.manifest().attribution);
            if !result.attribution.contains(&line) {
                result.attribution.push(line);
            }
            result.passages.push(passage);
            result.meta.push(meta);
        }

        if result.passages.is_empty() && !self.guard.tripped() {
            result.did_you_mean = self.did_you_mean(&selected, &plan)?;
        }
        Ok(result)
    }

    fn did_you_mean(&self, selected: &[&Pack], plan: &QueryPlan) -> Result<Vec<String>> {
        let mut near: Vec<(usize, String)> = Vec::new();
        for pack in selected {
            // A pack that cannot be read adds nothing; the search already noted it.
            if let Ok(found) = pack.near(&plan.exact) {
                near.extend(found);
            }
        }
        near.sort();
        near.dedup_by(|a, b| a.1 == b.1);
        Ok(near
            .into_iter()
            .take(self.limits.max_did_you_mean)
            .map(|(_, h)| sanitise(&h))
            .collect())
    }

    /// One passage: head, body cut at a sentence to fit, and the tail. `None` when no room is
    /// left under the total cap.
    fn shape(&self, pack: &Pack, hit: &Hit, remaining: usize) -> Option<(Passage, Meta, bool)> {
        let m = pack.manifest();
        let e = &hit.entry;
        let tail = format!(
            " [{} {}, {}, {}, adapted/trimmed]",
            m.name,
            m.version,
            sanitise(&m.licence),
            sanitise(&m.licence_url)
        );
        let head = if e.pos.is_empty() {
            format!("{}: ", sanitise(&e.headword))
        } else {
            format!("{} ({}): ", sanitise(&e.headword), sanitise(&e.pos))
        };
        let cap = self.limits.passage_chars.min(remaining);
        let fixed = head.chars().count() + tail.chars().count();
        if cap < fixed + 20 {
            return None;
        }
        let (body, cut) = cut_at_sentence(&sanitise(&e.body), cap - fixed);
        let text = format!("{head}{body}{tail}");
        let id = EntryId {
            pack: m.name.clone(),
            version: m.version.clone(),
            key: e.headword.clone(),
            ordinal: e.ordinal,
        }
        .format();
        let url = e
            .url
            .as_deref()
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(strip);
        Some((
            Passage {
                id,
                text,
                source: format!(
                    "{} ({}), version {}",
                    m.name,
                    sanitise(&m.licence),
                    m.version
                ),
            },
            Meta {
                score: if hit.tier == Tier::Exact {
                    0.0
                } else {
                    hit.score
                },
                url,
                pack: m.name.clone(),
                version: m.version.clone(),
                kind: e.kind.clone(),
                licence: sanitise(&m.licence),
                headword: sanitise(&e.headword),
                ordinal: e.ordinal,
            },
            cut,
        ))
    }
}

/// Cuts `text` to at most `max` characters at a sentence end, else a word end, with an
/// ellipsis. Returns whether it cut.
fn cut_at_sentence(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_owned(), false);
    }
    let room = max.saturating_sub(1);
    let head: Vec<char> = text.chars().take(room).collect();
    let sentence = head
        .iter()
        .rposition(|c| matches!(c, '.' | '!' | '?'))
        .filter(|i| *i > 0 && head.get(i + 1).is_none_or(|n| n.is_whitespace()));
    let word = head.iter().rposition(|c| c.is_whitespace());
    let end = sentence.map(|i| i + 1).or(word).unwrap_or(head.len());
    let mut out: String = head[..end].iter().collect();
    out = out.trim_end().to_owned();
    out.push('…');
    (out, true)
}
