//! Agent memory in two scopes: global (one fact per Markdown file with front matter, with an
//! index, term-based search, and a redaction check that keeps secrets out) and an environment's
//! own `Memory.md` ([`environment`]). The older project-shared and project-private scopes were
//! folded into the environment's file ([`migrate`]). Plus the session index ([`sessions`]) that
//! makes past sessions searchable, and the model cards agents search when they choose a model
//! ([`models`]), on the same retrieval primitives ([`retrieval`]).

#![warn(unreachable_pub)]

pub mod cache;
pub mod change;
pub mod consolidate;
pub mod environment;
pub mod fused;
pub mod graph;
pub mod lessons;
pub mod migrate;
pub mod models;
pub mod overlay;
pub mod policy;
pub mod retrieval;
pub mod rules;
mod search;
pub mod sessions;
pub mod stale;

use std::path::{Path, PathBuf};

pub use policy::{Confidence, Share};
pub use search::score;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// About the user, across every project: `<data>/memory/global/`.
    Global,
    /// One environment's `Memory.md` ([`environment`]); not a folder of entries, so a [`Store`]
    /// holds none.
    Environment,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Environment => "environment",
        }
    }

    /// The scope named `text`. `project`, `project-private`, `project_private` and `private`
    /// are the names of the scopes that were folded into the environment's memory; they are
    /// still accepted, as [`Scope::Environment`], for one protocol version (0.31) so agents and
    /// scripts that use them keep working (see [`Scope::is_legacy_name`]).
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "global" => Scope::Global,
            "environment" => Scope::Environment,
            _ if Scope::is_legacy_name(text) => Scope::Environment,
            _ => return None,
        })
    }

    /// Whether `text` is the old name of a scope that is now the environment's memory.
    pub fn is_legacy_name(text: &str) -> bool {
        matches!(
            text,
            "project" | "project-private" | "project_private" | "private"
        )
    }
}

/// What an entry records.
pub const KINDS: [&str; 5] = ["user", "feedback", "project", "reference", "lesson"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub description: String,
    /// One of [`KINDS`].
    pub kind: String,
    pub scope: Scope,
    pub created: String,
    pub source: String,
    pub body: String,
    /// `private: true` in the entry's file, which only the user writes: its text is a secret
    /// source for Ratio harnesses, and it is never put into a prompt unasked.
    pub private: bool,
    /// The `share` field: whether the entry may leave the machine
    /// ([`policy::may_send_off_machine`]).
    pub share: Share,
    /// The `confidence` field.
    pub confidence: Confidence,
    /// Links, validity dates and keywords, all optional ([`graph`]).
    pub meta: graph::Meta,
    pub path: PathBuf,
}

impl Entry {
    /// Whether the user keeps the entry on this computer: no model elsewhere is sent it.
    pub fn stays_here(&self) -> bool {
        self.private || self.share == Share::LocalOnly
    }
}

/// An entry's file as it is written: front matter in blocks, one per key with the lines that
/// belong to it, and everything after it. What Imperium does not know, and the bytes of the body,
/// go back as they were found.
struct Document {
    /// Up to and including the opening `---` line.
    open: String,
    blocks: Vec<Block>,
    /// From the closing `---` on: its line end, the blank lines, the body.
    tail: String,
    /// The line end of the front matter.
    newline: &'static str,
    /// The file starts like front matter that cannot be read: it never ends, or its `---` is not
    /// the whole first line.
    unclosed: bool,
}

/// One key of the front matter, or a comment or blank line.
struct Block {
    /// As the file spells it, but `share` and `confidence` as [`policy::key`] does.
    key: Option<String>,
    /// Its lines, line ends included.
    raw: String,
}

impl Block {
    /// The value on the key's own line, quotes taken off, read as
    /// [`imperium_api::markdown::front_matter`] reads it.
    fn value(&self) -> &str {
        let line = self.raw.lines().next().unwrap_or_default();
        let value = line.split_once(':').map_or("", |(_, value)| value).trim();
        let unquoted = |quote: char| value.strip_prefix(quote)?.strip_suffix(quote);
        unquoted('"').or_else(|| unquoted('\'')).unwrap_or(value)
    }
}

impl Document {
    /// An empty body under front matter with no keys.
    fn empty() -> Self {
        Document {
            open: "---\n".into(),
            blocks: Vec::new(),
            tail: "\n".into(),
            newline: "\n",
            unclosed: false,
        }
    }

    /// The file at `path`; `None` when there is none, an error when it cannot be read, so it is
    /// never replaced by a rewrite of nothing.
    fn read(path: &Path) -> Result<Option<Self>, MemoryError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(Document::parse(&text))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io(path, error)),
        }
    }

    fn parse(text: &str) -> Self {
        let unmarked = text.strip_prefix('\u{feff}').unwrap_or(text);
        let opened = ["---\n", "---\r\n"]
            .iter()
            .find_map(|fence| unmarked.strip_prefix(*fence));
        let closed = opened.and_then(|rest| {
            let end = rest.match_indices("\n---").map(|(at, _)| at).find(|at| {
                let after = &rest[at + 4..];
                after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n")
            })?;
            Some((rest, end))
        });
        let Some((rest, end)) = closed else {
            // No front matter: all of it is body, under front matter of its own from now on.
            return Document {
                tail: format!("\n\n{unmarked}"),
                unclosed: unmarked.trim_start().starts_with("---"),
                ..Document::empty()
            };
        };
        let open = &text[..text.len() - rest.len()];
        Document {
            open: open.to_string(),
            blocks: blocks(&rest[..=end]),
            tail: rest[end + 4..].to_string(),
            newline: if open.ends_with("\r\n") { "\r\n" } else { "\n" },
            unclosed: false,
        }
    }

    fn to_text(&self) -> String {
        let blocks: String = self.blocks.iter().map(|block| block.raw.as_str()).collect();
        format!("{}{blocks}---{}", self.open, self.tail)
    }

    /// The value of `key`, the last one when it is repeated.
    fn field(&self, key: &str) -> Option<&str> {
        self.blocks
            .iter()
            .rfind(|block| block.key.as_deref() == Some(key))
            .map(Block::value)
    }

    fn body(&self) -> &str {
        self.tail.trim()
    }

    /// Whether the entry may leave the machine, and its confidence.
    fn policy(&self) -> (Share, Confidence) {
        let fields = self
            .blocks
            .iter()
            .filter_map(|block| Some((block.key.as_deref()?, block.value())));
        // An indented `share` is part of another key's lines, so it may not be meant as the mark.
        // Of a repeated field the careful value counts, so here it can only keep the entry local.
        let indented = self
            .blocks
            .iter()
            .flat_map(|block| block.raw.lines())
            .filter_map(|line| line.trim_start_matches([' ', '\t', '-']).split_once(':'))
            .filter(|(name, _)| policy::key(name) == Some(policy::SHARE));
        let (share, confidence) = policy::read(fields.chain(indented));
        // `confidence: inferred; share: local-only`, as `Memory.md` has them, is one field here,
        // and a save that rewrites it would take the mark off.
        let in_confidence = self
            .blocks
            .iter()
            .filter(|block| block.key.as_deref() == Some(policy::CONFIDENCE))
            .any(|block| environment::says_local_only(&block.raw));
        // A mark may be among the fields that cannot be read.
        let share = if self.unclosed || in_confidence {
            Share::LocalOnly
        } else {
            share
        };
        (share, confidence)
    }

    /// The optional fields. `links` may be a list, one item a line, under its key.
    fn meta(&self) -> graph::Meta {
        let mut meta = graph::Meta::default();
        for block in &self.blocks {
            let Some(key) = block.key.as_deref() else {
                continue;
            };
            if meta.set(key, block.value()) && matches!(key, "links" | "keywords") {
                let items = block
                    .raw
                    .lines()
                    .skip(1)
                    .filter_map(|line| line.trim().strip_prefix("- "));
                for item in items {
                    if key == "links" {
                        meta.links.extend(graph::Link::parse(item));
                    } else {
                        meta.keywords.push(item.trim().to_string());
                    }
                }
            }
        }
        meta
    }

    /// Writes the fields of `new` that say something; the others keep their lines.
    fn set_meta(&mut self, new: &graph::Meta) {
        let old = self.meta();
        if !new.links.is_empty() && new.links != old.links {
            let items: String = new
                .links
                .iter()
                .map(|link| {
                    let target = link.target.replace(['\r', '\n'], " ");
                    format!("{}  - {}: {target}", self.newline, link.kind.as_str())
                })
                .collect();
            self.put("links", format!("links:{items}{}", self.newline));
        }
        if let Some(until) = &new.valid_until {
            self.set("valid-until", until);
        }
        if !new.keywords.is_empty() && new.keywords != old.keywords {
            self.set(
                "keywords",
                &new.keywords.join(", ").replace(['\r', '\n'], " "),
            );
        }
    }

    fn entry(&self, path: &Path, scope: Scope) -> Option<Entry> {
        let owned = |key: &str| self.field(key).map(str::to_string);
        let (share, confidence) = self.policy();
        Some(Entry {
            name: owned("name").or_else(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            })?,
            description: owned("description").unwrap_or_default(),
            kind: owned("type").unwrap_or_else(|| "project".into()),
            scope,
            created: owned("created").unwrap_or_default(),
            source: owned("source").unwrap_or_default(),
            body: self.body().to_string(),
            private: self.field("private").is_some_and(is_private),
            share,
            confidence,
            meta: self.meta(),
            path: path.to_path_buf(),
        })
    }

    /// Makes the known fields say what `entry` says. A field that says it already keeps its lines;
    /// a new one goes after the last known one, so the unknown keys keep their order. `private` is
    /// only the user's to write.
    fn set_fields(&mut self, entry: &Entry) {
        let (_, confidence) = self.policy();
        self.set("name", &entry.name);
        self.set("description", &entry.description.replace(['\r', '\n'], " "));
        self.set("type", &entry.kind);
        self.set("scope", entry.scope.as_str());
        self.set("created", &entry.created);
        self.set("source", &entry.source);
        if confidence != entry.confidence {
            // Of a repeated field the careful value counts, so only one may stay.
            let mut seen = false;
            self.blocks.retain(|block| {
                block.key.as_deref() != Some(policy::CONFIDENCE)
                    || !std::mem::replace(&mut seen, true)
            });
            self.set(policy::CONFIDENCE, entry.confidence.as_str());
        }
        // Last: a field set above may have held an indented mark among its lines.
        if self.policy().0 != entry.share || self.unclosed {
            self.set(policy::SHARE, entry.share.as_str());
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        if self.field(key).unwrap_or_default() == value {
            return;
        }
        self.put(key, format!("{key}: {value}{}", self.newline));
    }

    /// Puts the lines `raw` where the key `key` is, or after the last known one.
    fn put(&mut self, key: &str, raw: String) {
        let block = Block {
            key: Some(key.to_string()),
            raw,
        };
        let is = |block: &Block, keys: &[&str]| {
            block.key.as_deref().is_some_and(|key| keys.contains(&key))
        };
        if let Some(old) = self.blocks.iter().rposition(|block| is(block, &[key])) {
            self.blocks[old] = block;
            return;
        }
        let last_known = self.blocks.iter().rposition(|block| is(block, &KNOWN_KEYS));
        self.blocks.insert(last_known.map_or(0, |at| at + 1), block);
    }

    /// Replaces the body. One that is the same but for the space around it stays byte for byte.
    fn set_body(&mut self, body: &str) {
        let body = body.trim();
        if self.body() != body {
            let newline = self.newline;
            self.tail = format!("{newline}{newline}{body}{newline}");
        }
    }

    /// Replaces the one occurrence of `old` in the body with `new`, every other byte left alone.
    fn edit_body(&mut self, old: &str, new: &str) -> Result<(), MemoryError> {
        let body = replace_once(self.body(), old, new)?;
        let start = self.tail.len() - self.tail.trim_start().len();
        let end = self.tail.trim_end().len();
        self.tail = format!("{}{body}{}", &self.tail[..start], &self.tail[end..]);
        Ok(())
    }
}

/// The front matter keys Imperium reads and writes; any other is kept as it is.
const KNOWN_KEYS: [&str; 9] = [
    "name",
    "description",
    "type",
    "scope",
    "created",
    "source",
    "private",
    policy::SHARE,
    policy::CONFIDENCE,
];

/// The lines between the `---` lines, grouped by the key they belong to. Indented lines, list
/// items and lines with no `:` go on with the key above them, and so do blank lines before them.
fn blocks(text: &str) -> Vec<Block> {
    let blank = |line: &str| line.trim().is_empty();
    let mut blocks: Vec<Block> = Vec::new();
    for line in text.split_inclusive('\n') {
        let key = line
            .split_once(':')
            .filter(|_| !line.starts_with([' ', '\t', '#', '-']))
            .map(|(key, _)| policy::key(key).unwrap_or(key.trim()).to_string());
        let goes_on = key.is_none() && !blank(line) && !line.starts_with('#');
        let above = blocks.iter().rposition(|block| !blank(&block.raw));
        if let Some(above) = above.filter(|_| goes_on) {
            let gap: String = blocks.drain(above + 1..).map(|block| block.raw).collect();
            blocks[above].raw.push_str(&gap);
            blocks[above].raw.push_str(line);
        } else {
            blocks.push(Block {
                key,
                raw: line.to_string(),
            });
        }
    }
    blocks
}

/// A memory to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    pub name: String,
    pub description: String,
    pub kind: String,
    pub scope: Scope,
    pub body: String,
    /// Where it came from, such as a session id.
    pub source: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("names are 1–64 lowercase letters, digits, and hyphens: {0:?}")]
    BadName(String),
    #[error("type must be one of user, feedback, project, reference, lesson: {0:?}")]
    BadKind(String),
    #[error("a description is required")]
    NoDescription,
    #[error("{0} memory is not kept as separate entries here")]
    NoScope(&'static str),
    #[error("refused: the entry looks like it contains a secret ({0})")]
    LooksSecret(&'static str),
    #[error("{0}")]
    TooLong(String),
    /// An edit that cannot be applied: no such memory, or `old_string` is missing, not unique,
    /// or the same as the replacement.
    #[error("{0}")]
    Edit(String),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

/// The user's global memory entries. (An environment's memory is its `Memory.md`, see
/// [`environment::EnvironmentMemory`].)
#[derive(Debug, Clone)]
pub struct Store {
    global: PathBuf,
    recorder: change::Recorder,
    /// Set for a branch's store (MG/6).
    branch: Option<std::sync::Arc<overlay::Branch>>,
    /// The FTS5 cache [`search`](Self::search) ranks with, when turned on.
    cache: Option<cache::Cache>,
}

impl Store {
    /// `data_dir` is Imperium's data folder.
    pub fn new(data_dir: &Path) -> Self {
        Store {
            global: data_dir.join("memory").join("global"),
            recorder: change::Recorder::default(),
            branch: None,
            cache: None,
        }
    }

    /// This store ranking [`search`](Self::search) with the cache under `data_dir`
    /// (`memory.search_cache`).
    pub fn with_search_cache(mut self, data_dir: &Path) -> Self {
        self.cache = Some(cache::Cache::global(data_dir));
        self
    }

    /// The store with its writes told to `sink`.
    /// Brings a branch's files up to the shared memory; nothing for any other store.
    pub fn refresh(&self) {
        if let Some(branch) = &self.branch {
            branch.refresh();
        }
    }

    pub fn with_sink(mut self, sink: std::sync::Arc<dyn change::ChangeSink>) -> Self {
        self.recorder.sink = Some(sink);
        self
    }

    /// This store writing as `by`.
    pub fn by(&self, by: change::By) -> Self {
        let mut store = self.clone();
        store.recorder.by = by;
        store
    }

    /// Writes back the text the entry `name` had at an earlier time, as a new write: the same
    /// checks of the name and against secrets hold as for any other.
    pub fn restore(&self, name: &str, text: &str) -> Result<(), MemoryError> {
        let invalid = |why: &str| MemoryError::Edit(why.to_string());
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(invalid("not a memory name"));
        }
        if let Some(reason) = looks_secret(text) {
            return Err(MemoryError::LooksSecret(reason));
        }
        std::fs::create_dir_all(&self.global).map_err(|error| io(&self.global, error))?;
        let path = self.global.join(format!("{name}.md"));
        let before = self.recorder.before(&path);
        std::fs::write(&path, text).map_err(|error| io(&path, error))?;
        self.recorder.record(Scope::Global, name, &path, before);
        self.write_index(Scope::Global)
    }

    pub fn dir(&self, scope: Scope) -> Option<&Path> {
        match scope {
            Scope::Global => Some(&self.global),
            Scope::Environment => None,
        }
    }

    /// Every global entry, sorted by name.
    pub fn list(&self) -> Vec<Entry> {
        self.list_scope(Scope::Global)
    }

    fn list_scope(&self, scope: Scope) -> Vec<Entry> {
        let Some(dir) = self.dir(scope) else {
            return Vec::new();
        };
        let Ok(files) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut entries: Vec<Entry> = files
            .flatten()
            .map(|file| file.path())
            .filter(|path| {
                path.extension().is_some_and(|ext| ext == "md")
                    && path.file_name().is_some_and(|name| name != "INDEX.md")
            })
            .filter_map(|path| read_entry(&path, scope))
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    pub fn get(&self, name: &str) -> Option<Entry> {
        self.list().into_iter().find(|entry| entry.name == name)
    }

    /// Entries matching `query`, best first.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Entry> {
        let entries = self.current();
        let scores = self
            .cache
            .as_ref()
            .and_then(|cache| cache.score(&entries, query))
            .unwrap_or_else(|| score(&entries, query));
        let mut scored: Vec<(f64, Entry)> = scores
            .into_iter()
            .zip(entries.iter().cloned())
            .filter(|(score, _)| *score > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let chosen = scored
            .into_iter()
            .take(limit)
            .map(|(_, entry)| entry)
            .collect();
        graph::with_contradictions(chosen, &entries)
    }

    /// The global entries that hold today: not superseded and not expired.
    pub fn current(&self) -> Vec<Entry> {
        graph::current(self.list(), &today())
    }

    /// [`save_as`](Self::save_as) for text nobody approved: the entry is marked
    /// [`Confidence::Inferred`].
    pub fn save(&self, new: NewEntry) -> Result<Entry, MemoryError> {
        self.save_as(new, Confidence::Inferred)
    }

    /// Saves an entry, replacing one of the same name in the same scope, and rewrites the
    /// scope's `INDEX.md`. `confidence` is [`Confidence::Confirmed`] only when the user wrote or
    /// approved this text. Of an entry it replaces, the creation date, the `private` and `share`
    /// marks, and every front matter key Imperium does not know stay as they were.
    pub fn save_as(&self, new: NewEntry, confidence: Confidence) -> Result<Entry, MemoryError> {
        self.save_with(new, confidence, &graph::Meta::default())
    }

    /// [`save_as`](Self::save_as) with links, a last valid day and keywords; a field of `meta`
    /// left empty keeps what the entry had.
    pub fn save_with(
        &self,
        new: NewEntry,
        confidence: Confidence,
        meta: &graph::Meta,
    ) -> Result<Entry, MemoryError> {
        validate(&new)?;
        if let Some(reason) = looks_secret(&meta.to_line()) {
            return Err(MemoryError::LooksSecret(reason));
        }
        let dir = self
            .dir(new.scope)
            .ok_or(MemoryError::NoScope(new.scope.as_str()))?;
        std::fs::create_dir_all(dir).map_err(|error| io(dir, error))?;
        let path = dir.join(format!("{}.md", new.name));
        let found = Document::read(&path)?;
        let old = found
            .as_ref()
            .and_then(|document| document.entry(&path, new.scope));
        let entry = Entry {
            name: new.name,
            description: new.description.trim().to_string(),
            kind: new.kind,
            scope: new.scope,
            private: old.as_ref().is_some_and(|old| old.private),
            share: old.as_ref().map_or(Share::Default, |old| old.share),
            confidence,
            meta: old
                .as_ref()
                .map(|old| old.meta.clone())
                .unwrap_or_default()
                .merged(meta),
            created: old.map_or_else(today, |old| old.created),
            source: new.source,
            body: new.body,
            path: path.clone(),
        };
        let mut document = found.unwrap_or_else(Document::empty);
        document.set_fields(&entry);
        document.set_meta(meta);
        document.set_body(&entry.body);
        let before = self.recorder.before(&path);
        std::fs::write(&path, document.to_text()).map_err(|error| io(&path, error))?;
        self.recorder
            .record(entry.scope, &entry.name, &path, before);
        self.write_index(entry.scope)?;
        Ok(entry)
    }

    /// Deletes the named entry in `scope`; false when there was none.
    pub fn forget(&self, name: &str, scope: Scope) -> Result<bool, MemoryError> {
        let Some(dir) = self.dir(scope) else {
            return Ok(false);
        };
        let path = dir.join(format!("{name}.md"));
        let before = self.recorder.before(&path);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                self.recorder.record(scope, name, &path, before);
                self.write_index(scope)?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io(&path, error)),
        }
    }

    /// [`edit_as`](Self::edit_as) for a passage nobody approved: the entry is marked
    /// [`Confidence::Inferred`].
    pub fn edit(
        &self,
        name: &str,
        old: &str,
        new: &str,
        source: &str,
    ) -> Result<Entry, MemoryError> {
        self.edit_as(name, old, new, source, Confidence::Inferred)
    }

    /// Replaces the one occurrence of `old` in the body of the global entry `name` with `new`
    /// (the rules of `edit_file`: `old` must match exactly and be unique). The description, type
    /// and creation date stay, and so do the front matter keys Imperium does not know and every
    /// other byte of the body; `source` becomes the editor's. `confidence` is
    /// [`Confidence::Confirmed`] only when the user wrote or approved this edit; the entry then
    /// keeps the confidence it has, since they were shown the passage and not the rest. Refuses
    /// text that looks like a secret. The scope's `INDEX.md` is rewritten.
    pub fn edit_as(
        &self,
        name: &str,
        old: &str,
        new: &str,
        source: &str,
        confidence: Confidence,
    ) -> Result<Entry, MemoryError> {
        let (mut entry, mut document) = self.edited(name, old, new)?;
        entry.source = source.to_string();
        if confidence == Confidence::Inferred {
            entry.confidence = Confidence::Inferred;
        }
        document.set_fields(&entry);
        let before = self.recorder.before(&entry.path);
        std::fs::write(&entry.path, document.to_text()).map_err(|error| io(&entry.path, error))?;
        self.recorder
            .record(entry.scope, &entry.name, &entry.path, before);
        self.write_index(entry.scope)?;
        Ok(entry)
    }

    /// Whether [`edit`](Self::edit) would succeed, writing nothing; run before the user is asked
    /// to approve it.
    pub fn check_edit(&self, name: &str, old: &str, new: &str) -> Result<(), MemoryError> {
        self.edited(name, old, new).map(|_| ())
    }

    /// The entry `name` with its body edited, and its file with the same edit.
    fn edited(&self, name: &str, old: &str, new: &str) -> Result<(Entry, Document), MemoryError> {
        let missing = || MemoryError::Edit(format!("no global memory named {name:?}"));
        let mut entry = self.get(name).ok_or_else(missing)?;
        let mut document = Document::read(&entry.path)?.ok_or_else(missing)?;
        document.edit_body(old, new)?;
        entry.body = document.body().to_string();
        if let Some(reason) = looks_secret(&entry.body) {
            return Err(MemoryError::LooksSecret(reason));
        }
        Ok((entry, document))
    }

    /// Takes the global entry `name` out of memory, to `<data>/memory/trash/<name>.<date>.md`
    /// rather than deleting it (the user can move it back), and rewrites the index. Returns the
    /// file it went to, or `None` when there was no such entry.
    pub fn trash(&self, name: &str, scope: Scope) -> Result<Option<PathBuf>, MemoryError> {
        if scope != Scope::Global {
            return Ok(None);
        }
        let Some(entry) = self.get(name) else {
            return Ok(None);
        };
        let Some(trash) = self.global.parent().map(|memory| memory.join("trash")) else {
            return Ok(None);
        };
        std::fs::create_dir_all(&trash).map_err(|error| io(&trash, error))?;
        let stem = entry
            .path
            .file_stem()
            .map_or_else(|| name.to_string(), |s| s.to_string_lossy().into_owned());
        let date = today();
        let mut target = trash.join(format!("{stem}.{date}.md"));
        let mut n = 2;
        while target.exists() {
            target = trash.join(format!("{stem}.{date}-{n}.md"));
            n += 1;
        }
        let before = self.recorder.before(&entry.path);
        std::fs::rename(&entry.path, &target).map_err(|error| io(&entry.path, error))?;
        self.recorder.record(scope, name, &entry.path, before);
        self.write_index(scope)?;
        Ok(Some(target))
    }

    /// The index lines agents always see, cut at `max_chars`. Private entries are left out.
    pub fn index(&self, max_chars: usize) -> String {
        let mut text = String::new();
        for entry in self.current().into_iter().filter(|entry| !entry.private) {
            let line = format!(
                "- {} ({}, {}): {}\n",
                entry.name,
                entry.scope.as_str(),
                entry.kind,
                entry.description
            );
            if text.len() + line.len() > max_chars {
                text.push_str("- ... more entries; use memory_search\n");
                break;
            }
            text.push_str(&line);
        }
        text
    }

    fn write_index(&self, scope: Scope) -> Result<(), MemoryError> {
        let Some(dir) = self.dir(scope) else {
            return Ok(());
        };
        let mut text = format!(
            "# Memory index ({})\n\nGenerated by Imperium; edit the entries, not this file.\n\n",
            scope.as_str()
        );
        for entry in self.list_scope(scope) {
            text.push_str(&format!(
                "- [{}]({}.md): {}\n",
                entry.name, entry.name, entry.description
            ));
        }
        let path = dir.join("INDEX.md");
        std::fs::write(&path, text).map_err(|error| io(&path, error))
    }
}

/// `text` with its one occurrence of `old` replaced by `new`; none, several, an empty `old` or
/// an unchanged result is an error.
pub fn replace_once(text: &str, old: &str, new: &str) -> Result<String, MemoryError> {
    if old.is_empty() {
        return Err(MemoryError::Edit("old_string must not be empty".into()));
    }
    if old == new {
        return Err(MemoryError::Edit(
            "old_string and new_string are the same".into(),
        ));
    }
    match text.matches(old).count() {
        0 => Err(MemoryError::Edit(
            "old_string not found in the memory".into(),
        )),
        1 => Ok(text.replacen(old, new, 1)),
        n => Err(MemoryError::Edit(format!(
            "old_string occurs {n} times in the memory; include more context so it is unique"
        ))),
    }
}

fn io(path: &Path, error: std::io::Error) -> MemoryError {
    MemoryError::Io(path.display().to_string(), error)
}

fn read_entry(path: &Path, scope: Scope) -> Option<Entry> {
    Document::read(path).ok()??.entry(path, scope)
}

/// Whether a `private` field says so: anything but a plain no does, so a misspelt mark keeps the
/// entry private.
fn is_private(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "false" | "no"
    )
}

fn validate(new: &NewEntry) -> Result<(), MemoryError> {
    let name_ok = !new.name.is_empty()
        && new.name.len() <= 64
        && new
            .name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !new.name.starts_with('-');
    if !name_ok {
        return Err(MemoryError::BadName(new.name.clone()));
    }
    if !KINDS.contains(&new.kind.as_str()) {
        return Err(MemoryError::BadKind(new.kind.clone()));
    }
    if new.description.trim().is_empty() {
        return Err(MemoryError::NoDescription);
    }
    if let Some(reason) = looks_secret(&format!("{}\n{}", new.description, new.body)) {
        return Err(MemoryError::LooksSecret(reason));
    }
    Ok(())
}

/// A reason the text looks like it holds a credential, if it does: any finding of
/// [`imperium_api::secrets`], certain or not.
pub fn looks_secret(text: &str) -> Option<&'static str> {
    imperium_api::secrets::any(text)
}

/// A stable folder name for a project: FNV-1a of its canonical path, in hex.
pub fn project_id(dir: &Path) -> String {
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in canonical.to_string_lossy().to_lowercase().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let name = canonical
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    format!("{slug}-{hash:016x}")
}

/// Today's date (UTC) as `YYYY-MM-DD`.
/// Today, `YYYY-MM-DD`, in UTC.
pub fn today() -> String {
    let days = imperium_api::time::unix_secs() / 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, scope: Scope, description: &str, body: &str) -> NewEntry {
        NewEntry {
            name: name.into(),
            description: description.into(),
            kind: "feedback".into(),
            scope,
            body: body.into(),
            source: "test".into(),
        }
    }

    #[test]
    fn edit_replaces_one_occurrence_and_keeps_the_rest() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        store
            .save(entry(
                "tools",
                Scope::Global,
                "Tool choices",
                "Use pnpm.\nUse vitest.",
            ))
            .unwrap();
        let created = store.get("tools").unwrap().created;
        let edited = store.edit("tools", "pnpm", "bun", "session x").unwrap();
        assert_eq!(edited.body, "Use bun.\nUse vitest.");
        let again = store.get("tools").unwrap();
        assert_eq!(again.description, "Tool choices");
        assert_eq!(again.kind, "feedback");
        assert_eq!(again.created, created);
        assert_eq!(again.source, "session x");
        // Missing, non-unique, empty, unchanged and secret-looking edits change nothing.
        let missing = store.edit("tools", "yarn", "bun", "s").unwrap_err();
        assert!(missing.to_string().contains("not found"), "{missing}");
        let twice = store.edit("tools", "Use ", "Prefer ", "s").unwrap_err();
        assert!(twice.to_string().contains("2 times"), "{twice}");
        store.edit("tools", "", "x", "s").unwrap_err();
        store.edit("tools", "bun", "bun", "s").unwrap_err();
        store
            .edit(
                "tools",
                "bun",
                "sk-abcdefghijklmnopqrstuvwxyz0123456789",
                "s",
            )
            .unwrap_err();
        store.edit("absent", "a", "b", "s").unwrap_err();
        assert_eq!(store.get("tools").unwrap().body, "Use bun.\nUse vitest.");
    }

    #[test]
    fn a_private_entry_stays_private_and_out_of_the_index() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        let saved = store
            .save(entry("pin", Scope::Global, "The door", "It is 0000."))
            .unwrap();
        assert!(!saved.private);
        let text = std::fs::read_to_string(&saved.path).unwrap();
        std::fs::write(
            &saved.path,
            text.replacen("---\n", "---\nprivate: true\n", 1),
        )
        .unwrap();
        assert!(store.get("pin").unwrap().private);
        assert!(!store.index(1000).contains("pin"));
        // Neither an edit nor a replacement by an agent takes the mark off.
        assert!(store.edit("pin", "0000", "1111", "s").unwrap().private);
        assert!(store.get("pin").unwrap().private);
        store
            .save(entry("pin", Scope::Global, "The door", "It is 2222."))
            .unwrap();
        assert!(store.get("pin").unwrap().private);
    }

    /// An entry written by hand or by another tool: keys Imperium does not know, values over
    /// several lines, comments, and a body with odd spacing.
    const FOREIGN: &str = "---\n# kept by hand\nname: tools\ntags:\n  - build\n  - js\ndescription: >\n  Tool choices\n\n  of the team\nmetadata:\n  type: feedback\n  nested: {a: 1}\ntype: feedback\nscope: global\ncreated: 2026-01-02\n\nmodel: \"x: y\"\nsource: import\nallowed-tools: Read, Edit\n---\n\n\n  Use pnpm.  \n\n---\n\nUse vitest.\t\n\n\n";

    /// `text` as the file of the global entry `tools`.
    fn store_with(text: &str) -> (tempfile::TempDir, Store, PathBuf) {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        let dir = store.dir(Scope::Global).unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tools.md");
        std::fs::write(&path, text).unwrap();
        (data, store, path)
    }

    #[test]
    fn save_edit_and_forget_keep_unknown_keys_and_the_body_bytes() {
        for text in [
            FOREIGN.to_string(),
            FOREIGN.replace('\n', "\r\n"),
            format!("\u{feff}{FOREIGN}"),
        ] {
            let newline = if text.contains('\r') { "\r\n" } else { "\n" };
            let (_data, store, path) = store_with(&text);
            let read = || std::fs::read_to_string(&path).unwrap();
            let old = store.get("tools").unwrap();
            assert_eq!(
                (old.kind.as_str(), old.source.as_str()),
                ("feedback", "import")
            );

            // An edit changes the passage, the source and the confidence, and no other byte.
            store.edit("tools", "pnpm", "bun", "session x").unwrap();
            let edited = text.replace("Use pnpm.", "Use bun.").replace(
                &format!("source: import{newline}"),
                &format!("source: session x{newline}confidence: inferred{newline}"),
            );
            assert_eq!(read(), edited);

            // Saving it with the body it has: the description's lines are the only others to go.
            let mut new = entry("tools", Scope::Global, "Tools", "");
            new.body = store.get("tools").unwrap().body;
            new.source = "session x".into();
            store.save(new).unwrap();
            let folded =
                format!("description: >{newline}  Tool choices{newline}{newline}  of the team");
            let saved = edited.replace(&folded, "description: Tools");
            assert_eq!(read(), saved);

            // A new body leaves the front matter as it is.
            let mut new = entry("tools", Scope::Global, "Tools", "Ask first.");
            new.source = "session x".into();
            store.save(new).unwrap();
            let front = &saved[..saved.find("  Use bun.").unwrap()];
            let front = front.trim_end();
            assert_eq!(
                read(),
                format!("{front}{newline}{newline}Ask first.{newline}")
            );

            // Forgetting moves the file as it is.
            let before = read();
            let moved = store.trash("tools", Scope::Global).unwrap().unwrap();
            assert_eq!(std::fs::read_to_string(moved).unwrap(), before);
        }
    }

    #[test]
    fn forgetting_one_entry_leaves_the_others_as_they_are() {
        let (_data, store, path) = store_with(FOREIGN);
        store
            .save(entry("other", Scope::Global, "second", "two"))
            .unwrap();
        assert!(store.forget("other", Scope::Global).unwrap());
        assert_eq!(std::fs::read_to_string(path).unwrap(), FOREIGN);
    }

    #[test]
    fn share_and_confidence_are_read_kept_and_written() {
        // Without the fields: no mark, confirmed.
        let (_data, store, path) = store_with(FOREIGN);
        let read = store.get("tools").unwrap();
        assert_eq!(
            (read.share, read.confidence),
            (Share::Default, Confidence::Confirmed)
        );
        let marked = FOREIGN.replacen(
            "name: tools\n",
            "name: tools\nshare: local-only # mine\nconfidence: confirmed\n",
            1,
        );
        std::fs::write(&path, marked).unwrap();
        assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);

        // An agent's edit and save keep the user's share mark and are inferred.
        let edited = store.edit("tools", "pnpm", "bun", "s").unwrap();
        assert_eq!(
            (edited.share, edited.confidence),
            (Share::LocalOnly, Confidence::Inferred)
        );
        let new = || entry("tools", Scope::Global, "Tools", "Ask first.");
        store.save(new()).unwrap();
        let read = store.get("tools").unwrap();
        assert_eq!(
            (read.share, read.confidence),
            (Share::LocalOnly, Confidence::Inferred)
        );

        // Text the user approved is confirmed again.
        store.save_as(new(), Confidence::Confirmed).unwrap();
        let read = store.get("tools").unwrap();
        assert_eq!(
            (read.share, read.confidence),
            (Share::LocalOnly, Confidence::Confirmed)
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("share: local-only # mine\n"), "{text}");
    }

    #[test]
    fn an_approved_edit_keeps_the_confidence_the_entry_has() {
        let (_data, store, _path) = store_with(FOREIGN);
        let approved = |old: &str, new: &str| {
            let edited = store.edit_as("tools", old, new, "s", Confidence::Confirmed);
            assert_eq!(
                store.get("tools").unwrap().confidence,
                edited.as_ref().unwrap().confidence
            );
            edited.unwrap().confidence
        };
        assert_eq!(approved("pnpm", "bun"), Confidence::Confirmed);
        store.edit("tools", "vitest", "jest", "s").unwrap();
        // The user saw the passage, not the rest of what an agent concluded.
        assert_eq!(approved("bun", "pnpm"), Confidence::Inferred);
    }

    #[test]
    fn a_policy_key_spelled_another_way_is_read_and_replaced() {
        for mark in [
            "Share: local-only",
            "\"share\": local-only",
            "'SHARE' : local-only # do not upload",
            "share: local-only; do not upload",
        ] {
            let text = FOREIGN.replacen("name: tools\n", &format!("name: tools\n{mark}\n"), 1);
            let (_data, store, path) = store_with(&text);
            assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);
            store.edit("tools", "pnpm", "bun", "s").unwrap();
            assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(&format!("name: tools\n{mark}\n")), "{text}");
        }

        // The confidence is changed where it stands, and said once.
        let twice = "name: tools\nConfidence: inferred\nconfidence: confirmed\n";
        let (_data, store, path) = store_with(&FOREIGN.replacen("name: tools\n", twice, 1));
        assert_eq!(store.get("tools").unwrap().confidence, Confidence::Inferred);
        let new = entry("tools", Scope::Global, "Tools", "Ask first.");
        store.save_as(new, Confidence::Confirmed).unwrap();
        assert_eq!(
            store.get("tools").unwrap().confidence,
            Confidence::Confirmed
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("name: tools\nconfidence: confirmed\ntags:"),
            "{text}"
        );
    }

    #[test]
    fn an_indented_share_key_keeps_the_entry_on_the_machine() {
        // Under a key an edit and a save rewrite, under one they do not, and under none.
        for (above, mark) in [
            ("source: import\n", "  share: local-only\n"),
            ("description: >\n  Tool choices\n", "\tShare: local-only\n"),
            ("model: \"x: y\"\n", " share: local-only # mine\n"),
            ("  - js\n", "  - share: local-only\n"),
            ("---\n# kept by hand\n", "  share: local-only\n"),
            // Not indented, but on the line of a key a save rewrites.
            ("name: tools\n", "confidence: inferred; share: local-only\n"),
        ] {
            let text = FOREIGN.replacen(above, &format!("{above}{mark}"), 1);
            assert_ne!(text, FOREIGN);
            let (_data, store, _path) = store_with(&text);
            let share = || store.get("tools").unwrap().share;
            assert_eq!(share(), Share::LocalOnly, "{mark}");
            store.edit("tools", "pnpm", "bun", "s").unwrap();
            assert_eq!(share(), Share::LocalOnly, "{mark}");
            let new = entry("tools", Scope::Global, "Tools", "Ask first.");
            store.save_as(new, Confidence::Confirmed).unwrap();
            assert_eq!(share(), Share::LocalOnly, "{mark}");
        }
        // It never loosens the mark that stands in its place.
        let text = "name: tools\nshare: local-only\nmetadata:\n  share: default\n";
        let (_data, store, _path) = store_with(&format!("---\n{text}---\n\nUse pnpm.\n"));
        assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);
    }

    #[test]
    fn an_approved_new_entry_is_written_as_before_the_fields_existed() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        let new = entry("tools", Scope::Global, "Tool choices", "Use pnpm.");
        let saved = store.save_as(new, Confidence::Confirmed).unwrap();
        assert_eq!(
            std::fs::read_to_string(&saved.path).unwrap(),
            format!(
                "---\nname: tools\ndescription: Tool choices\ntype: feedback\nscope: global\ncreated: {}\nsource: test\n---\n\nUse pnpm.\n",
                saved.created
            )
        );
    }

    #[test]
    fn a_file_whose_fields_cannot_be_read_stays_on_the_machine() {
        let (_data, store, path) = store_with("---\nshare: local-only\n\nUse pnpm.\n");
        assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);
        // Rewriting it gives it front matter, which keeps that.
        store.edit("tools", "pnpm", "bun", "s").unwrap();
        assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.ends_with("---\n\n---\nshare: local-only\n\nUse bun.\n"),
            "{text}"
        );
        // So does front matter that does not start on the first line, or not with a bare `---`.
        for text in [
            "\n---\nshare: local-only\n---\n\nUse pnpm.\n",
            "--- \nshare: local-only\n---\n\nUse pnpm.\n",
        ] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);
            store.edit("tools", "pnpm", "bun", "s").unwrap();
            assert_eq!(store.get("tools").unwrap().share, Share::LocalOnly);
        }
        // Text with no front matter at all has no mark to miss.
        std::fs::write(&path, "Use pnpm.\n").unwrap();
        assert_eq!(store.get("tools").unwrap().share, Share::Default);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_overwritten() {
        let (_data, store, path) = store_with("");
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        let saved = store.save(entry("tools", Scope::Global, "d", "b"));
        assert!(matches!(saved, Err(MemoryError::Io(..))));
        assert_eq!(std::fs::read(&path).unwrap(), [0xff, 0xfe, 0x00]);
    }

    #[test]
    fn trash_moves_an_entry_aside_and_updates_the_index() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        store
            .save(entry("a", Scope::Global, "first", "one"))
            .unwrap();
        store
            .save(entry("b", Scope::Global, "second", "two"))
            .unwrap();
        let moved = store.trash("a", Scope::Global).unwrap().unwrap();
        assert!(moved.starts_with(data.path().join("memory/trash")));
        assert!(std::fs::read_to_string(&moved).unwrap().contains("one"));
        assert!(store.get("a").is_none());
        let index = std::fs::read_to_string(data.path().join("memory/global/INDEX.md")).unwrap();
        assert!(index.contains("[b](b.md)"), "{index}");
        assert!(!index.contains("[a](a.md)"), "{index}");
        assert!(store.trash("a", Scope::Global).unwrap().is_none());
        // The same name saved and trashed again does not overwrite the first copy.
        store
            .save(entry("a", Scope::Global, "again", "three"))
            .unwrap();
        let second = store.trash("a", Scope::Global).unwrap().unwrap();
        assert_ne!(moved, second);
        assert!(moved.exists() && second.exists());
    }

    #[test]
    fn entries_save_list_search_and_forget() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        store
            .save(entry(
                "prefers-pnpm",
                Scope::Global,
                "Uses pnpm, never npm",
                "Run pnpm install.",
            ))
            .unwrap();
        let saved = store
            .save(entry(
                "windows-first",
                Scope::Global,
                "CI must pass on Windows",
                "Test with cmd quoting.",
            ))
            .unwrap();
        assert!(saved.path.starts_with(data.path()));
        let index = std::fs::read_to_string(data.path().join("memory/global/INDEX.md")).unwrap();
        assert!(
            index.contains("[windows-first](windows-first.md)"),
            "{index}"
        );

        let names: Vec<_> = store.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["prefers-pnpm", "windows-first"]);
        assert_eq!(
            store.search("which package manager, npm or pnpm?", 5)[0].name,
            "prefers-pnpm"
        );
        assert_eq!(store.search("windows quoting", 5)[0].name, "windows-first");
        assert!(store.search("kubernetes", 5).is_empty());
        assert!(
            store
                .index(1000)
                .contains("- prefers-pnpm (global, feedback): Uses pnpm, never npm")
        );

        // Saving again replaces the entry and keeps its creation date.
        let created = store.get("prefers-pnpm").unwrap().created;
        store
            .save(entry(
                "prefers-pnpm",
                Scope::Global,
                "Uses pnpm",
                "Updated.",
            ))
            .unwrap();
        let updated = store.get("prefers-pnpm").unwrap();
        assert_eq!(
            (updated.body.as_str(), updated.created),
            ("Updated.", created)
        );

        assert!(store.forget("windows-first", Scope::Global).unwrap());
        assert!(!store.forget("windows-first", Scope::Global).unwrap());
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn the_old_project_scope_names_mean_the_environment() {
        for name in ["project", "project-private", "project_private", "private"] {
            assert_eq!(Scope::parse(name), Some(Scope::Environment), "{name}");
            assert!(Scope::is_legacy_name(name));
        }
        assert_eq!(Scope::parse("environment"), Some(Scope::Environment));
        assert!(!Scope::is_legacy_name("environment"));
        assert_eq!(Scope::parse("global"), Some(Scope::Global));
        assert_eq!(Scope::parse("elsewhere"), None);
    }

    #[test]
    fn invalid_or_secret_entries_are_refused() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        let bad_name = store.save(entry("Has Spaces", Scope::Global, "d", "b"));
        assert!(matches!(bad_name, Err(MemoryError::BadName(_))));
        let not_entries = store.save(entry("x", Scope::Environment, "d", "b"));
        assert!(matches!(not_entries, Err(MemoryError::NoScope(_))));
        let key = store.save(entry(
            "key",
            Scope::Global,
            "the key",
            &["token is sk-", "abcdefghijklmnopqrstuvwx"].concat(),
        ));
        assert!(matches!(key, Err(MemoryError::LooksSecret(_))));
        assert_eq!(
            looks_secret("see docs/backlog.md and https://example.com/a/b"),
            None
        );
        assert!(looks_secret(&["ghp_", "0123456789abcdefghijABCDEFGHIJ"].concat()).is_some());
        let jwt = [
            "eyJ",
            "hbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTYifQ.c2lnbmF0dXJl",
        ]
        .concat();
        let url = ["postgres://admin:", "hunter2", "@db.internal/app"].concat();
        for (case, body) in [jwt, url].iter().enumerate() {
            let saved = store.save(entry("key", Scope::Global, "the key", body));
            assert!(
                matches!(saved, Err(MemoryError::LooksSecret(_))),
                "case {case}"
            );
        }
    }

    #[test]
    fn dates_and_project_ids_are_well_formed() {
        let date = today();
        assert_eq!(date.len(), 10);
        assert!(date.starts_with("20"));
        let id = project_id(Path::new("/some/My Project"));
        assert!(id.starts_with("my-project-"), "{id}");
    }
}
