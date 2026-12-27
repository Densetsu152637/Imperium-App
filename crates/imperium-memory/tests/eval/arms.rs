//! The rankings under test, all behind [`Arm`] so a new one plugs in without touching the
//! queries, and the session and docs corpora.

use std::fs;
use std::path::PathBuf;

use imperium_memory::cache::Cache;
use imperium_memory::fused::{self, Spread};
use imperium_memory::policy::Cloud;
use imperium_memory::sessions::{SearchQuery, SearchScope, SessionIndex, SessionSource};
use imperium_memory::{Entry, Scope, graph, score};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde::Deserialize;

/// How deep every arm is asked to rank.
pub const DEPTH: usize = 10;

/// One name found, and the characters an agent would be shown for it.
#[derive(Debug, Clone)]
pub struct Found {
    pub name: String,
    pub chars: usize,
}

pub trait Arm {
    fn search(&self, query: &str) -> Vec<Found>;
}

/// Arms an ablation calls for that do not exist in this tree; reported as "not built".
pub const NOT_BUILT: [&str; 1] = ["vector (the runner has no embedding model)"];

fn found(entry: &Entry) -> Found {
    Found {
        name: entry.name.clone(),
        chars: entry.name.len() + entry.description.len() + entry.body.len(),
    }
}

/// The entries with a positive score, best first; equal scores keep their order.
pub fn by_score(pool: &[Entry], scores: Vec<f64>) -> Vec<Entry> {
    let mut order: Vec<usize> = (0..pool.len()).filter(|&at| scores[at] > 0.0).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    order
        .into_iter()
        .take(DEPTH)
        .map(|at| pool[at].clone())
        .collect()
}

/// The baseline: the term scorer over everything.
pub struct Term(pub Vec<Entry>);

impl Arm for Term {
    fn search(&self, query: &str) -> Vec<Found> {
        by_score(&self.0, score(&self.0, query))
            .iter()
            .map(found)
            .collect()
    }
}

/// What `Store::search` does: the term scorer over what holds today, plus contradictions.
pub struct Current(pub Vec<Entry>);

impl Current {
    pub fn new(pool: &[Entry]) -> Self {
        Current(graph::current(pool.to_vec(), &imperium_memory::today()))
    }
}

impl Arm for Current {
    fn search(&self, query: &str) -> Vec<Found> {
        let chosen = by_score(&self.0, score(&self.0, query));
        graph::with_contradictions(chosen, &self.0)
            .iter()
            .map(found)
            .collect()
    }
}

/// What `Store::search` does with `memory.search_cache` on.
pub struct Cached {
    pool: Vec<Entry>,
    cache: Cache,
    _dir: tempfile::TempDir,
}

impl Cached {
    /// The arm with its cache built, and the cache's size in bytes.
    pub fn new(pool: &[Entry]) -> (Self, u64) {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = Cache::global(dir.path());
        let pool = Current::new(pool).0;
        cache.score(&pool, "").expect("build the cache");
        let bytes = fs::metadata(cache.path()).expect("cache file").len();
        let arm = Cached {
            pool,
            cache,
            _dir: dir,
        };
        (arm, bytes)
    }
}

impl Arm for Cached {
    fn search(&self, query: &str) -> Vec<Found> {
        let scores = self.cache.score(&self.pool, query).expect("the cache");
        graph::with_contradictions(by_score(&self.pool, scores), &self.pool)
            .iter()
            .map(found)
            .collect()
    }
}

/// The fused recall agents use, without its vector arm.
pub struct Fused {
    pub pool: Vec<Entry>,
    pub spread: Spread,
}

impl Arm for Fused {
    fn search(&self, query: &str) -> Vec<Found> {
        let query = fused::Query {
            text: query,
            paths: &[],
            limit: DEPTH,
            cloud: Cloud::Deny,
        };
        fused::retrieve_with(&self.pool, &query, None, self.spread)
            .iter()
            .map(found)
            .collect()
    }
}

/// The docs snapshot, one entry per heading, named `<file>#<heading>`.
pub fn docs(files: &[(String, String)]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for (file, text) in files {
        let (mut fence, mut open) = (false, false);
        for line in text.lines() {
            fence ^= line.starts_with("```");
            let marks = line.len() - line.trim_start_matches('#').len();
            if !fence && marks >= 2 && line[marks..].starts_with(' ') {
                let heading = line[marks..].trim();
                out.push(Entry {
                    name: format!("{file}#{heading}"),
                    description: heading.into(),
                    kind: "reference".into(),
                    scope: Scope::Global,
                    created: String::new(),
                    source: file.clone(),
                    body: String::new(),
                    private: false,
                    share: Default::default(),
                    confidence: Default::default(),
                    meta: Default::default(),
                    path: PathBuf::new(),
                });
                open = true;
            } else if open && let Some(section) = out.last_mut() {
                section.body.push_str(line);
                section.body.push('\n');
            }
        }
    }
    out
}

#[derive(Debug, Deserialize)]
struct Session {
    id: String,
    title: String,
    turns: Vec<String>,
}

/// The session corpus in a real index with no embedder.
pub struct Sessions {
    index: SessionIndex,
    pub bytes: u64,
    _dir: tempfile::TempDir,
}

impl Sessions {
    pub fn new(corpus: &str) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut sources = Vec::new();
        let mut bytes = 0;
        for line in corpus.lines().filter(|line| !line.is_empty()) {
            let session: Session = serde_json::from_str(line).expect("sessions.jsonl");
            let journal = dir.path().join(format!("{}.jsonl", session.id));
            let mut text = String::new();
            for (at, turn) in session.turns.iter().enumerate() {
                let event = AgentEvent {
                    agent_id: "root".into(),
                    event: SessionEvent::TurnStarted {
                        text: turn.clone(),
                        attachments: Vec::new(),
                    },
                };
                let mut value = serde_json::to_value(&event).expect("event");
                value["at_ms"] = serde_json::json!(1_700_000_000_000_u64 + at as u64);
                text.push_str(&format!("{value}\n"));
            }
            bytes += text.len() as u64;
            fs::write(&journal, text).expect("journal");
            sources.push(SessionSource {
                id: session.id,
                journal,
                title: session.title,
                ..SessionSource::default()
            });
        }
        let index = SessionIndex::open(&dir.path().join("index"));
        index.sync(&sources);
        for source in &sources {
            index.update(&source.id, u64::MAX).expect("index session");
        }
        Sessions {
            index,
            bytes,
            _dir: dir,
        }
    }
}

impl Arm for Sessions {
    fn search(&self, query: &str) -> Vec<Found> {
        let query = SearchQuery {
            text: query,
            scope: SearchScope::All,
            archived: None,
            limit: DEPTH,
            exclude: None,
        };
        self.index
            .search(&query, None)
            .into_iter()
            .map(|hit| Found {
                chars: hit.snippet.text.len(),
                name: hit.session_id,
            })
            .collect()
    }
}
