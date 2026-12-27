//! Fused retrieval of memories: a term arm, a vector arm when an embedding model is given, a
//! mention arm that needs no model, and one hop of link expansion (docs/17-memory.md).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::graph::{self, LinkKind};
use crate::policy::{Cloud, may_send_off_machine};
use crate::{Entry, retrieval};

/// Cosine similarity below which the vector arm does not list an entry, so that a query nothing
/// bears on finds nothing.
const MIN_SIMILARITY: f32 = 0.35;
/// How many of the best hits are expanded along their links.
const EXPANDED: usize = 5;
/// How much of its parent's score a linked entry gets, besides the weight of the link's kind.
const HOP: f64 = 0.5;
/// The most entries embedded in one search; the rest follow in later ones.
const EMBED_BATCH: usize = 32;
/// Personalized PageRank (MG/7): the share of a step that follows an edge, and how many steps.
const DAMPING: f64 = 0.5;
const ITERATIONS: usize = 20;

/// How scores spread over links after fusion. Only [`OneHop`](Self::OneHop) is used by the
/// product; [`PageRank`](Self::PageRank) is an experiment for the evaluation to compare.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Spread {
    #[default]
    OneHop,
    PageRank,
}

/// The call that embeds texts.
pub type Embed<'a> = dyn Fn(&[String]) -> Option<Vec<Vec<f32>>> + 'a;

/// An embedding model, and where its vectors are cached.
pub struct Vectors<'a> {
    pub model: &'a str,
    pub cache: PathBuf,
    /// The vectors of the texts, or `None` when the call fails or takes too long.
    pub embed: &'a Embed<'a>,
}

pub struct Query<'a> {
    pub text: &'a str,
    /// Files the agent has been working on, for the mention arm.
    pub paths: &'a [String],
    pub limit: usize,
    /// `memory.cloud`: nothing is sent to the embedding model unless it allows everything.
    pub cloud: Cloud,
}

/// Those of `pool` that bear on the query, best first, the other side of a contradiction with
/// them. `pool` holds only the entries that may be returned.
pub fn retrieve(pool: &[Entry], query: &Query<'_>, vectors: Option<&Vectors<'_>>) -> Vec<Entry> {
    retrieve_with(pool, query, vectors, Spread::OneHop)
}

/// [`retrieve`] with the way scores spread chosen.
pub fn retrieve_with(
    pool: &[Entry],
    query: &Query<'_>,
    vectors: Option<&Vectors<'_>>,
    spread: Spread,
) -> Vec<Entry> {
    let mut arms = vec![
        ranked(crate::score(pool, query.text), 0.0),
        ranked(mention_scores(pool, query), 0.0),
    ];
    if let Some(vectors) = vectors {
        arms.push(vector_arm(pool, query, vectors));
    }
    let mut scores: HashMap<usize, f64> = retrieval::fuse(&arms).into_iter().collect();
    let order = match spread {
        Spread::OneHop => {
            expand(pool, &mut scores);
            by_score(&scores)
        }
        Spread::PageRank => page_rank(pool, &scores),
    };
    let chosen = order
        .into_iter()
        .take(query.limit)
        .map(|(at, _)| pool[at].clone())
        .collect();
    graph::with_contradictions(chosen, pool)
}

/// The indices whose score is above `floor`, best first.
fn ranked(scores: Vec<f64>, floor: f64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..scores.len()).filter(|&at| scores[at] > floor).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    order
}

/// Words that name something exactly: paths, globs, flags, file names and `code` spans.
fn exact_keys(entry: &Entry) -> HashSet<String> {
    let mut keys = HashSet::new();
    keys.insert(entry.name.to_lowercase());
    for link in &entry.meta.links {
        if link.kind == LinkKind::AppliesTo {
            keys.insert(link.target.to_lowercase());
        }
    }
    for text in [entry.description.as_str(), entry.body.as_str()] {
        for span in text.split('`').skip(1).step_by(2) {
            if span.len() >= 3 && !span.contains('\n') {
                keys.insert(span.to_lowercase());
            }
        }
        for word in text.split_whitespace() {
            let word = word.trim_matches(|c: char| "`\"'()[]{},;:!?.".contains(c));
            let dotted = word
                .rsplit_once('.')
                .is_some_and(|(stem, ext)| stem.len() > 1 && (1..=4).contains(&ext.len()));
            if (3..=MAX_WORD).contains(&word.len())
                && (word.contains(['/', '\\', '_']) || word.starts_with("--") || dotted)
            {
                keys.insert(word.to_lowercase());
            }
        }
    }
    keys
}

/// Whether `text` holds `key` as a whole word or path, not inside a longer one.
fn mentions(text: &str, key: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    text.match_indices(key).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(part)
            && !text[at + key.len()..].chars().next().is_some_and(part)
    })
}

/// Longer than any path: matching a word against a glob costs up to the square of its length.
const MAX_WORD: usize = 1024;

/// `*` within one path segment, `**` across them; a glob with no `/` matches a file name.
fn glob_matches(glob: &str, path: &str) -> bool {
    fn matches(glob: &[u8], path: &[u8]) -> bool {
        match glob {
            [] => path.is_empty(),
            [b'*', b'*', rest @ ..] => {
                let rest = rest.strip_prefix(b"/").unwrap_or(rest);
                (0..=path.len()).any(|at| matches(rest, &path[at..]))
            }
            [b'*', rest @ ..] => (0..=path.len())
                .take_while(|&at| at == 0 || path[at - 1] != b'/')
                .any(|at| matches(rest, &path[at..])),
            [first, rest @ ..] => path
                .split_first()
                .is_some_and(|(head, tail)| head == first && matches(rest, tail)),
        }
    }
    let path = path.replace('\\', "/");
    let name = path.rsplit('/').next().unwrap_or(&path);
    let subject = if glob.contains('/') { &path } else { name };
    // Bounded: entries are written by agents, and each `*` multiplies the work.
    glob.contains('*')
        && glob.matches('*').count() <= 6
        && matches(glob.as_bytes(), subject.as_bytes())
}

/// Each matched key weighs less the more entries have it.
fn mention_scores(pool: &[Entry], query: &Query<'_>) -> Vec<f64> {
    let text = query.text.to_lowercase();
    let paths: Vec<String> = query.paths.iter().map(|path| path.to_lowercase()).collect();
    let keys: Vec<HashSet<String>> = pool.iter().map(exact_keys).collect();
    let mut having: HashMap<&str, usize> = HashMap::new();
    for key in keys.iter().flatten() {
        *having.entry(key.as_str()).or_default() += 1;
    }
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| "`\"'(),;:!?.".contains(c))
                .to_string()
        })
        .filter(|word| word.len() <= MAX_WORD)
        .collect();
    keys.iter()
        .map(|keys| {
            keys.iter()
                .filter(|key| {
                    mentions(&text, key)
                        || paths.iter().any(|path| mentions(path, key))
                        || words
                            .iter()
                            .chain(&paths)
                            .any(|path| glob_matches(key, path))
                })
                .map(|key| (1.0 + pool.len() as f64 / having[key.as_str()] as f64).ln())
                .sum()
        })
        .collect()
}

fn by_score(scores: &HashMap<usize, f64>) -> Vec<(usize, f64)> {
    let mut order: Vec<(usize, f64)> = scores.iter().map(|(&at, &score)| (at, score)).collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    order
}

/// What a link of each kind is worth.
fn weight(kind: LinkKind) -> f64 {
    match kind {
        LinkKind::DependsOn | LinkKind::Contradicts => 1.0,
        LinkKind::Related => 0.6,
        // Neither names another entry, and what is superseded is not in the pool.
        LinkKind::Supersedes | LinkKind::AppliesTo | LinkKind::DerivedFrom => 0.0,
    }
}

/// Personalized PageRank seeded by the best fused hits, over the typed links (either direction)
/// and a node for every mention key two or more entries share. Fused hits it does not reach keep
/// their order after those it does; with no edge or no seed the fused order stands.
fn page_rank(pool: &[Entry], scores: &HashMap<usize, f64>) -> Vec<(usize, f64)> {
    let fused = by_score(scores);
    let mut edges: Vec<Vec<(usize, f64)>> = vec![Vec::new(); pool.len()];
    for (from, entry) in pool.iter().enumerate() {
        for link in graph::links(entry) {
            let weight = weight(link.kind);
            for (to, other) in pool.iter().enumerate() {
                if to != from && weight > 0.0 && other.name == link.target {
                    edges[from].push((to, weight));
                    edges[to].push((from, weight));
                }
            }
        }
    }
    let mut mentioned: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (at, entry) in pool.iter().enumerate() {
        for key in exact_keys(entry) {
            mentioned.entry(key).or_default().push(at);
        }
    }
    for having in mentioned.into_values().filter(|having| having.len() > 1) {
        let node = edges.len();
        edges.push(having.iter().map(|&at| (at, 1.0)).collect());
        for at in having {
            edges[at].push((node, 1.0));
        }
    }
    let seeds = &fused[..fused.len().min(EXPANDED)];
    let total: f64 = seeds.iter().map(|(_, score)| score).sum();
    if total <= 0.0 || edges.iter().all(Vec::is_empty) {
        return fused;
    }
    let mut teleport = vec![0.0; edges.len()];
    for &(at, score) in seeds {
        teleport[at] = score / total;
    }
    let mut mass = teleport.clone();
    for _ in 0..ITERATIONS {
        let mut next = vec![0.0; edges.len()];
        let mut jump = 1.0 - DAMPING;
        for (from, out) in edges.iter().enumerate() {
            let sum: f64 = out.iter().map(|(_, weight)| weight).sum();
            if sum <= 0.0 {
                jump += DAMPING * mass[from];
                continue;
            }
            for &(to, weight) in out {
                next[to] += DAMPING * mass[from] * weight / sum;
            }
        }
        for (at, share) in teleport.iter().enumerate() {
            next[at] += jump * share;
        }
        mass = next;
    }
    let reached = mass
        .iter()
        .take(pool.len())
        .enumerate()
        .filter(|(_, mass)| **mass > 0.0)
        .map(|(at, &mass)| (at, mass))
        .collect();
    let mut order = by_score(&reached);
    order.extend(fused.into_iter().filter(|(at, _)| mass[*at] <= 0.0));
    order
}

/// One hop from the best hits, over links in either direction.
fn expand(pool: &[Entry], scores: &mut HashMap<usize, f64>) {
    let mut best: Vec<(usize, f64)> = scores.iter().map(|(&at, &score)| (at, score)).collect();
    best.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    for (at, score) in best.into_iter().take(EXPANDED) {
        for (other, entry) in pool.iter().enumerate() {
            if other == at {
                continue;
            }
            let out = graph::links(&pool[at])
                .into_iter()
                .filter(|link| link.target == entry.name);
            let back = graph::links(entry)
                .into_iter()
                .filter(|link| link.target == pool[at].name);
            let linked = out
                .chain(back)
                .map(|link| weight(link.kind))
                .fold(0.0, f64::max);
            let through = score * linked * HOP;
            if through > 0.0 && scores.get(&other).is_none_or(|&had| had < through) {
                scores.insert(other, through);
            }
        }
    }
}

/// FNV-1a, so that the cache's keys hold from one build to the next.
fn key(model: &str, text: &str) -> String {
    let hash = model
        .bytes()
        .chain([0])
        .chain(text.bytes())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{hash:016x}")
}

fn read_cache(path: &Path) -> HashMap<String, Vec<f32>> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Ranks by similarity. Only entries that may leave the machine are embedded, private ones
/// never, and each text once.
fn vector_arm(pool: &[Entry], query: &Query<'_>, vectors: &Vectors<'_>) -> Vec<usize> {
    if query.cloud != Cloud::Allow || query.text.trim().is_empty() {
        return Vec::new();
    }
    let texts: Vec<(usize, String, String)> = pool
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.private && may_send_off_machine(entry, query.cloud))
        .map(|(at, entry)| {
            let text = format!(
                "{}\n{}\n{}\n{}",
                entry.name,
                entry.description,
                entry.meta.keywords.join(", "),
                entry.body
            );
            (at, key(vectors.model, &text), text)
        })
        .collect();
    let mut cache = read_cache(&vectors.cache);
    let missing: Vec<&(usize, String, String)> = texts
        .iter()
        .filter(|(_, key, _)| !cache.contains_key(key))
        .take(EMBED_BATCH)
        .collect();
    // The query goes with the new entries, in one call.
    let mut batch: Vec<String> = missing.iter().map(|(_, _, text)| text.clone()).collect();
    batch.push(query.text.to_string());
    let Some(mut answered) = (vectors.embed)(&batch) else {
        return Vec::new();
    };
    if answered.len() != batch.len() {
        return Vec::new();
    }
    let Some(asked) = answered.pop() else {
        return Vec::new();
    };
    if !missing.is_empty() {
        for ((_, key, _), vector) in missing.iter().zip(answered) {
            cache.insert(key.clone(), vector);
        }
        // A cache that cannot be written only costs another call.
        if let Some(parent) = vectors.cache.parent()
            && std::fs::create_dir_all(parent).is_ok()
            && let Ok(text) = serde_json::to_string(&cache)
        {
            let _ = std::fs::write(&vectors.cache, text);
        }
    }
    let mut similar: Vec<(usize, f32)> = texts
        .iter()
        .filter_map(|(at, key, _)| Some((*at, retrieval::cosine(&asked, cache.get(key)?))))
        .filter(|(_, similarity)| *similarity >= MIN_SIMILARITY)
        .collect();
    similar.sort_by(|a, b| b.1.total_cmp(&a.1));
    similar.into_iter().map(|(at, _)| at).collect()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn pool() -> Vec<Entry> {
        crate::environment::entries(
            "## build\n_how to build (project)_\nLinks: depends-on cache\n\nrun it\n\n\
             ## cache\n_compiler settings (project)_\n\nsccache\n\n\
             ## styles\n_frontend (project)_\nLinks: applies-to src/**/*.css\n\ntabs\n\n\
             ## secret\n_hidden (project, private)_\n\nhush\n\n\
             ## local\n_here (project)_\n<!-- share: local-only -->\n\nstay\n",
        )
    }

    fn query<'a>(text: &'a str, cloud: Cloud) -> Query<'a> {
        Query {
            text,
            paths: &[],
            limit: 5,
            cloud,
        }
    }

    fn names(found: Vec<Entry>) -> Vec<String> {
        found.into_iter().map(|entry| entry.name).collect()
    }

    #[test]
    fn terms_mentions_and_links_need_no_model() {
        let pool = pool();
        let ask = |text| names(retrieve(&pool, &query(text, Cloud::Deny), None));
        assert_eq!(ask("how do I build"), ["build", "cache"]);
        assert_eq!(ask("edit src/ui/a.css"), ["styles"]);
        assert!(ask("unrelated question").is_empty());
    }

    #[test]
    fn a_hosted_model_never_gets_what_may_not_leave_and_nothing_twice() {
        let pool = pool();
        let sent = RefCell::new(Vec::new());
        let embed = |texts: &[String]| {
            sent.borrow_mut().extend(texts.to_vec());
            Some(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        };
        let dir = tempfile::tempdir().unwrap();
        let vectors = Vectors {
            model: "m",
            cache: dir.path().join("v.json"),
            embed: &embed,
        };
        for cloud in [Cloud::Deny, Cloud::IndexOnly] {
            retrieve(&pool, &query("zebra", cloud), Some(&vectors));
        }
        assert!(sent.borrow().is_empty());
        let first = names(retrieve(
            &pool,
            &query("zebra", Cloud::Allow),
            Some(&vectors),
        ));
        assert!(
            !sent
                .borrow()
                .iter()
                .any(|t| t.contains("hush") || t.contains("stay"))
        );
        let after = sent.borrow().len();
        let second = names(retrieve(
            &pool,
            &query("zebra", Cloud::Allow),
            Some(&vectors),
        ));
        assert_eq!(first, second);
        assert_eq!(sent.borrow().len(), after + 1);
        let failing = |_: &[String]| None;
        let vectors = Vectors {
            embed: &failing,
            ..vectors
        };
        assert_eq!(
            names(retrieve(
                &pool,
                &query("build", Cloud::Allow),
                Some(&vectors)
            )),
            ["build", "cache"]
        );
    }
}

#[cfg(test)]
mod page_rank_tests {
    use super::*;

    #[test]
    fn without_edges_the_fused_order_stands() {
        let data = tempfile::tempdir().unwrap();
        let store = crate::Store::new(data.path());
        for (name, body) in [("alpha", "deploy"), ("beta", "deploy deploy")] {
            store
                .save(crate::NewEntry {
                    name: name.into(),
                    description: body.into(),
                    kind: "user".into(),
                    scope: crate::Scope::Global,
                    source: "test".into(),
                    body: body.into(),
                })
                .unwrap();
        }
        let pool = store.list();
        let scores = HashMap::from([(0, 0.1), (1, 0.2)]);
        assert_eq!(page_rank(&pool, &scores), by_score(&scores));
        assert_eq!(page_rank(&pool, &HashMap::new()), Vec::new());
    }
}
