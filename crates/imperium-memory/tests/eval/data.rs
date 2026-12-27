//! The committed corpora and queries, their checks, and the generated distractors.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use imperium_memory::{Entry, Scope, Store};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The fewest queries a type may have in the dev and in the test split.
pub const MIN_QUERIES: usize = 20;
pub const SPLITS: [&str; 2] = ["dev", "test"];

pub fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/eval/data")
}

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub distractor_seed: u64,
    pub bootstrap_seed: u64,
    pub bootstrap_samples: usize,
    pub test_frozen: bool,
    /// File name under the data folder to the SHA-256 of its bytes.
    pub files: BTreeMap<String, String>,
}

pub fn manifest() -> Manifest {
    serde_json::from_str(&read("manifest.json")).expect("manifest.json")
}

pub fn read(name: &str) -> String {
    let path = dir().join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Every file whose bytes differ from the manifest; `bytes` reads one by its manifest name.
pub fn changed_files(manifest: &Manifest, bytes: impl Fn(&str) -> Vec<u8>) -> Vec<String> {
    manifest
        .files
        .iter()
        .filter(|(name, hash)| sha256(&bytes(name)) != **hash)
        .map(|(name, _)| name.clone())
        .collect()
}

pub fn file_bytes(name: &str) -> Vec<u8> {
    std::fs::read(dir().join(name)).unwrap_or_default()
}

#[derive(Debug, Clone, Deserialize)]
pub struct Query {
    #[allow(dead_code)] // Names the query in `Debug` output only.
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// `memory`, `session` or `docs`.
    pub corpus: String,
    pub text: String,
    /// Names that answer it; empty when nothing should be found.
    pub relevant: Vec<String>,
    /// Outdated names that must not come back.
    pub superseded: Vec<String>,
}

fn lines<T: for<'de> Deserialize<'de>>(name: &str) -> Vec<T> {
    read(name)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{name}: {error}")))
        .collect()
}

pub fn queries(split: &str) -> Vec<Query> {
    lines(&format!("queries-{split}.jsonl"))
}

/// Query types of `queries` with fewer than [`MIN_QUERIES`], with their count. `types` are
/// those that must be there.
pub fn thin_types(queries: &[Query], types: &HashSet<String>) -> Vec<(String, usize)> {
    let mut found: Vec<(String, usize)> = types
        .iter()
        .map(|kind| {
            let count = queries.iter().filter(|query| &query.kind == kind).count();
            (kind.clone(), count)
        })
        .filter(|(_, count)| *count < MIN_QUERIES)
        .collect();
    found.sort();
    found
}

#[derive(Debug, Clone, Deserialize)]
struct Curated {
    name: String,
    description: String,
    body: String,
    #[serde(default)]
    valid_until: Option<String>,
    #[serde(default)]
    links: Vec<String>,
}

/// The curated memories, written as files and read back by the product's own parser.
pub fn curated() -> Vec<Entry> {
    let temp = tempfile::tempdir().expect("temp dir");
    let global = temp.path().join("memory").join("global");
    std::fs::create_dir_all(&global).expect("global dir");
    for entry in lines::<Curated>("corpus.jsonl") {
        let mut text = format!(
            "---\nname: {}\ndescription: {}\ntype: project\n",
            entry.name, entry.description
        );
        if let Some(until) = &entry.valid_until {
            text.push_str(&format!("valid-until: {until}\n"));
        }
        if !entry.links.is_empty() {
            text.push_str("links:\n");
            for link in &entry.links {
                text.push_str(&format!("  - {link}\n"));
            }
        }
        text.push_str(&format!("---\n\n{}\n", entry.body));
        std::fs::write(global.join(format!("{}.md", entry.name)), text).expect("entry");
    }
    Store::new(temp.path()).list()
}

/// SplitMix64: the same stream on every machine.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const WORDS: [&str; 48] = [
    "service", "project", "module", "build", "release", "config", "folder", "window", "request",
    "report", "branch", "panel", "session", "default", "update", "script", "server", "client",
    "worker", "queue", "index", "value", "field", "screen", "button", "record", "export", "import",
    "schema", "table", "route", "token", "limit", "event", "stream", "model", "agent", "memory",
    "search", "setting", "version", "package", "test", "log", "cache", "path", "port", "file",
];

/// `curated` followed by seeded distractors up to `size` entries.
pub fn grown(curated: &[Entry], size: usize, seed: u64) -> Vec<Entry> {
    let mut rng = Rng(seed);
    let mut pool = curated.to_vec();
    let phrase = |rng: &mut Rng, n: usize| {
        (0..n)
            .map(|_| WORDS[rng.below(WORDS.len())])
            .collect::<Vec<_>>()
            .join(" ")
    };
    for at in pool.len()..size {
        pool.push(Entry {
            name: format!("note-{at:05}"),
            description: phrase(&mut rng, 5),
            kind: "project".into(),
            scope: Scope::Global,
            created: "2000-01-01".into(),
            source: "eval".into(),
            body: phrase(&mut rng, 30),
            private: false,
            share: Default::default(),
            confidence: Default::default(),
            meta: Default::default(),
            path: PathBuf::new(),
        });
    }
    pool
}
