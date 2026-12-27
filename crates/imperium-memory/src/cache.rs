//! A derived SQLite FTS5 cache of one scope's memories, under `<data>/memory/index/`. The files
//! of memory are the source of truth: every search first brings the cache level with the entries
//! it is given, so deleting it loses nothing, and whatever goes wrong with it the caller falls
//! back to the term scorer ([`crate::score`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, TransactionBehavior, params};

use crate::Entry;

/// Raise it when the tables or what is indexed change: an older file is rebuilt.
const SCHEMA: i64 = 1;

/// How long to wait for another process's write before giving up.
const BUSY: Duration = Duration::from_millis(500);

/// `entry` is the index; the other tables are declared for later nodes and stay empty.
const TABLES: &str = "
    CREATE VIRTUAL TABLE entry USING fts5(
        hash UNINDEXED, name, description, body, tokenize = 'unicode61 remove_diacritics 0');
    INSERT INTO entry(entry, rank) VALUES('secure-delete', 1);
    CREATE TABLE link(hash TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL);
    CREATE TABLE mention(hash TEXT NOT NULL, key TEXT NOT NULL);
    CREATE TABLE vector(hash TEXT NOT NULL, model TEXT NOT NULL, vector BLOB NOT NULL);
    CREATE TABLE stale(hash TEXT NOT NULL, reason TEXT NOT NULL);
";

static WARNED: AtomicBool = AtomicBool::new(false);

enum Failure {
    /// The file is damaged or of another schema.
    Rebuild,
    Other(String),
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Failure::Rebuild,
            _ => Failure::Other(error.to_string()),
        }
    }
}

/// The cache of one scope.
#[derive(Debug, Clone)]
pub struct Cache {
    path: PathBuf,
}

impl Cache {
    /// The global memories' cache.
    pub fn global(data_dir: &Path) -> Self {
        Self::named(data_dir, "global")
    }

    /// The cache of the environment memory kept in `file`.
    pub fn environment(data_dir: &Path, file: &Path) -> Self {
        Self::named(data_dir, &hash(&[&file.to_string_lossy()]))
    }

    fn named(data_dir: &Path, name: &str) -> Self {
        Cache {
            path: data_dir
                .join("memory")
                .join("index")
                .join(format!("{name}.sqlite")),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A relevance score per entry (0 when nothing matches), in the order of `entries`, which
    /// are all the scope holds: rows for anything else are removed. `None` when the cache cannot
    /// be used.
    pub fn score(&self, entries: &[Entry], query: &str) -> Option<Vec<f64>> {
        let result = match self.try_score(entries, query) {
            Err(Failure::Rebuild) => {
                self.remove();
                self.try_score(entries, query)
            }
            other => other,
        };
        match result {
            Ok(scores) => Some(scores),
            Err(failure) => {
                if !WARNED.swap(true, Ordering::Relaxed) {
                    let error = match failure {
                        Failure::Rebuild => "it is damaged and could not be rebuilt".into(),
                        Failure::Other(error) => error,
                    };
                    tracing::warn!(
                        path = %self.path.display(),
                        %error,
                        "the memory search cache cannot be used; searching without it"
                    );
                }
                None
            }
        }
    }

    /// A file that cannot be removed fails the next open, and the caller falls back.
    fn remove(&self) {
        let mut journal = self.path.clone().into_os_string();
        journal.push("-journal");
        let _ = std::fs::remove_file(journal);
        let _ = std::fs::remove_file(&self.path);
    }

    fn open(&self) -> Result<Connection, Failure> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| Failure::Other(error.to_string()))?;
        }
        let mut connection = Connection::open(&self.path)?;
        connection.busy_timeout(BUSY)?;
        // The pragma answers with a row.
        connection.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
        if version(&connection)? == 0 {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Another process may have made the tables while this one waited.
            if version(&transaction)? == 0 {
                transaction.execute_batch(TABLES)?;
                transaction.pragma_update(None, "user_version", SCHEMA)?;
            }
            transaction.commit()?;
        }
        let tables: i64 = connection.query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE name IN ('entry', 'link', 'mention', 'vector', 'stale')",
            [],
            |row| row.get(0),
        )?;
        if version(&connection)? != SCHEMA || tables != 5 {
            return Err(Failure::Rebuild);
        }
        Ok(connection)
    }

    fn try_score(&self, entries: &[Entry], query: &str) -> Result<Vec<f64>, Failure> {
        let mut connection = self.open()?;
        let rows: Vec<(String, [String; 3])> = entries.iter().map(row).collect();
        sync(&mut connection, &rows)?;
        let terms: HashSet<String> = crate::retrieval::words(query, 3).into_iter().collect();
        if terms.is_empty() {
            return Ok(vec![0.0; entries.len()]);
        }
        let mut terms: Vec<String> = terms.into_iter().collect();
        terms.sort();
        // Each term is quoted, so none is read as FTS5 syntax.
        let terms: Vec<String> = terms
            .iter()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect();
        let mut statement = connection.prepare(
            "SELECT hash, bm25(entry, 0.0, 3.0, 2.0, 1.0) FROM entry WHERE entry MATCH ?1",
        )?;
        let found = statement
            .query_map([terms.join(" OR ")], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
            })?
            .collect::<Result<HashMap<_, _>, _>>()?;
        // bm25 is lower for a better match; every match stays above 0.
        Ok(rows
            .iter()
            .map(|(hash, _)| {
                found
                    .get(hash)
                    .map_or(0.0, |rank| (-rank).max(f64::MIN_POSITIVE))
            })
            .collect())
    }
}

fn version(connection: &Connection) -> rusqlite::Result<i64> {
    connection.query_row("PRAGMA user_version", [], |row| row.get(0))
}

/// What is indexed of `entry`, as the term scorer reads it, and its hash.
fn row(entry: &Entry) -> (String, [String; 3]) {
    let words = |text: &str| crate::retrieval::words(text, 3).join(" ");
    let fields = [
        words(&entry.name.replace('-', " ")),
        words(&format!(
            "{} {}",
            entry.description,
            entry.meta.keywords.join(" ")
        )),
        words(&entry.body),
    ];
    (hash(&[&fields[0], &fields[1], &fields[2]]), fields)
}

/// FNV-1a over `parts`, so the keys hold from one build to the next.
fn hash(parts: &[&str]) -> String {
    let hash = parts
        .iter()
        .flat_map(|part| part.bytes().chain([0]))
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{hash:016x}")
}

fn cached(connection: &Connection) -> rusqlite::Result<HashSet<String>> {
    connection
        .prepare("SELECT hash FROM entry")?
        .query_map([], |row| row.get(0))?
        .collect()
}

/// Makes the cached rows those of `rows`. Takes a write lock only when they differ.
fn sync(connection: &mut Connection, rows: &[(String, [String; 3])]) -> Result<(), Failure> {
    let wanted: HashSet<&str> = rows.iter().map(|(hash, _)| hash.as_str()).collect();
    let level = |had: &HashSet<String>| {
        had.len() == wanted.len() && had.iter().all(|hash| wanted.contains(hash.as_str()))
    };
    if level(&cached(connection)?) {
        return Ok(());
    }
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut had = cached(&transaction)?;
    for hash in &had {
        if !wanted.contains(hash.as_str()) {
            transaction.execute("DELETE FROM entry WHERE hash = ?1", [hash])?;
        }
    }
    for (hash, [name, description, body]) in rows {
        if had.insert(hash.clone()) {
            transaction.execute(
                "INSERT INTO entry(hash, name, description, body) VALUES(?1, ?2, ?3, ?4)",
                params![hash, name, description, body],
            )?;
        }
    }
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewEntry, Scope, Store};

    fn save(store: &Store, name: &str, body: &str) {
        store
            .save(NewEntry {
                name: name.into(),
                description: format!("about {name}"),
                kind: "project".into(),
                scope: Scope::Global,
                source: "test".into(),
                body: body.into(),
            })
            .unwrap();
    }

    fn names(store: &Store, query: &str) -> Vec<String> {
        store
            .search(query, 10)
            .into_iter()
            .map(|entry| entry.name)
            .collect()
    }

    #[test]
    fn it_is_rebuilt_after_deletion_damage_and_an_older_schema() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path()).with_search_cache(data.path());
        save(&store, "package-manager", "Use pnpm.");
        let cache = Cache::global(data.path());
        let first = names(&store, "pnpm");
        assert_eq!(first, ["package-manager"]);
        assert!(cache.path().is_file());
        std::fs::remove_dir_all(cache.path().parent().unwrap()).unwrap();
        assert_eq!(names(&store, "pnpm"), first);
        std::fs::write(
            cache.path(),
            "not a database, but long enough to be read as one",
        )
        .unwrap();
        assert_eq!(
            cache.score(&store.list(), "pnpm").map(|s| s[0] > 0.0),
            Some(true)
        );
        Connection::open(cache.path())
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert_eq!(names(&store, "pnpm"), first);
        assert_eq!(
            version(&Connection::open(cache.path()).unwrap()).unwrap(),
            SCHEMA
        );
    }

    #[test]
    fn removed_and_edited_text_leaves_the_cache() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path()).with_search_cache(data.path());
        save(&store, "one", "zebra crossing");
        save(&store, "two", "giraffe crossing");
        save(&store, "three", "walrus crossing");
        assert_eq!(names(&store, "crossing").len(), 3);
        store.forget("one", Scope::Global).unwrap();
        store.trash("two", Scope::Global).unwrap();
        store.edit("three", "walrus", "otter", "test").unwrap();
        for gone in ["zebra", "giraffe", "walrus"] {
            assert!(names(&store, gone).is_empty(), "{gone}");
        }
        let rows = cached(&Connection::open(Cache::global(data.path()).path()).unwrap()).unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn an_unusable_cache_leaves_search_working() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path()).with_search_cache(data.path());
        save(&store, "package-manager", "Use pnpm.");
        // A file where the folder should be.
        std::fs::write(data.path().join("memory").join("index"), "").unwrap();
        assert!(
            Cache::global(data.path())
                .score(&store.list(), "pnpm")
                .is_none()
        );
        assert_eq!(names(&store, "pnpm"), ["package-manager"]);
    }

    #[test]
    fn a_query_is_never_read_as_syntax() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path()).with_search_cache(data.path());
        save(&store, "package-manager", "Use pnpm.");
        let cache = Cache::global(data.path());
        for query in ["\"pnpm", "pnpm AND NOT (x) *", "name:pnpm^2", "NEAR(pnpm)"] {
            let scores = cache.score(&store.list(), query).unwrap();
            assert!(scores[0] > 0.0, "{query}");
        }
        assert_eq!(cache.score(&store.list(), "* \" :").unwrap(), [0.0]);
    }
}
