//! Where kept memory is written down, and the index of it. The files are looked at for every
//! request, since the user may change them with any editor, but read again only when one changed.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use imperium_memory::{Entry, Store, environment};

use super::kept::Index;

/// The memory requests are compared with. Every session has the same one unless it works on a
/// branch of its own, so a few are kept.
const INDEXES: usize = 4;

/// The files that hold memory.
#[derive(Debug, Clone, Default)]
pub struct KeptSources {
    stores: Vec<Store>,
    files: Vec<MemoryFile>,
}

#[derive(Debug, Clone)]
struct MemoryFile {
    path: PathBuf,
    /// The environment it belongs to: it has to be readable then.
    environment: Option<String>,
}

/// What a file looked like: another one means it was changed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp {
    path: PathBuf,
    len: u64,
    changed: Option<SystemTime>,
}

fn stamp(path: PathBuf, metadata: &std::fs::Metadata) -> Stamp {
    Stamp {
        path,
        len: metadata.len(),
        changed: metadata.modified().ok(),
    }
}

/// Whether there is just no such file.
fn missing(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

impl MemoryFile {
    /// `None` for a file that is not there, or that cannot be read and is no environment's.
    fn looked_at<T>(&self, found: std::io::Result<T>) -> Result<Option<T>, String> {
        match (found, &self.environment) {
            (Ok(found), _) => Ok(Some(found)),
            (Err(error), Some(name)) if !missing(&error) => Err(format!(
                "the memory of the environment {name} ({}) cannot be read, so what it keeps on \
                 this computer cannot be left out: {error}",
                self.path.display()
            )),
            (Err(_), _) => Ok(None),
        }
    }
}

/// How often a global entry that cannot be read is tried, and the pause between: an editor or a
/// virus scanner holds a file for a moment.
const TRIES: usize = 6;
const PAUSE: Duration = Duration::from_millis(50);

/// The entries of `store`. It leaves out what it cannot read, so the files it gave nothing for are
/// looked at: one that is no entry stays out, one that cannot be read is an error.
fn global_entries(store: &Store) -> Result<Vec<Entry>, String> {
    let mut unreadable = None;
    for turn in 0..TRIES {
        if turn > 0 {
            std::thread::sleep(PAUSE);
        }
        // Looked for before the entries are read: a lock that ends in between is seen.
        unreadable = unreadable_file(store);
        if unreadable.is_none() {
            let entries = store.list();
            unreadable = unreadable_file(store);
            if unreadable.is_none() {
                return Ok(entries);
            }
        }
    }
    let (file, error) = unreadable.expect("the last try found one");
    Err(format!(
        "the memory {} cannot be read, so it cannot be left out if you keep it on this computer: \
         {error}",
        file.display()
    ))
}

/// A file among the global entries that is there and cannot be read.
fn unreadable_file(store: &Store) -> Option<(PathBuf, std::io::Error)> {
    let dir = store.dir(imperium_memory::Scope::Global)?;
    std::fs::read_dir(dir).ok()?.flatten().find_map(|file| {
        let path = file.path();
        if path.extension().is_none_or(|ext| ext != "md") || path.is_dir() {
            return None;
        }
        let error = std::fs::File::open(&path).err()?;
        (!missing(&error)).then_some((path, error))
    })
}

impl KeptSources {
    /// With the global entries of `store`.
    #[must_use]
    pub fn store(mut self, store: Store) -> Self {
        let dir = |store: &Store| {
            store
                .dir(imperium_memory::Scope::Global)
                .map(Path::to_owned)
        };
        if !self.stores.iter().any(|had| dir(had) == dir(&store)) {
            self.stores.push(store);
        }
        self
    }

    /// With the `Memory.md` of the environment `name`.
    #[must_use]
    pub fn environment(mut self, name: &str, path: PathBuf) -> Self {
        self.files.retain(|had| had.path != path);
        self.files.push(MemoryFile {
            path,
            environment: Some(name.to_owned()),
        });
        self
    }

    /// With a `Memory.md` no environment has now, if there is one at `path`.
    #[must_use]
    pub fn other(mut self, path: PathBuf) -> Self {
        if !self.files.iter().any(|had| had.path == path) {
            self.files.push(MemoryFile {
                path,
                environment: None,
            });
        }
        self
    }

    pub(super) fn with(mut self, more: KeptSources) -> Self {
        for store in more.stores {
            self = self.store(store);
        }
        for file in more.files {
            if !self.files.iter().any(|had| had.path == file.path) {
                self.files.push(file);
            }
        }
        self
    }

    fn stamps(&self) -> Result<Vec<Stamp>, String> {
        let mut stamps = Vec::new();
        for store in &self.stores {
            let Some(dir) = store.dir(imperium_memory::Scope::Global) else {
                continue;
            };
            let files = match std::fs::read_dir(dir) {
                Ok(files) => files,
                Err(error) if missing(&error) => continue,
                Err(error) => {
                    return Err(format!(
                        "the global memory ({}) cannot be read: {error}",
                        dir.display()
                    ));
                }
            };
            for file in files.flatten() {
                let path = file.path();
                // The listing has the facts already; a link says nothing of its file.
                let facts = match file.metadata() {
                    Ok(facts) if !facts.is_symlink() => Ok(facts),
                    _ => std::fs::metadata(&path),
                };
                if let Ok(facts) = facts {
                    stamps.push(stamp(path, &facts));
                }
            }
        }
        for file in &self.files {
            if let Some(facts) = file.looked_at(std::fs::metadata(&file.path))? {
                stamps.push(stamp(file.path.clone(), &facts));
            }
        }
        stamps.sort();
        Ok(stamps)
    }

    fn entries(&self) -> Result<Vec<Entry>, String> {
        let mut entries = Vec::new();
        for store in &self.stores {
            entries.extend(global_entries(store)?);
        }
        for file in &self.files {
            if let Some(bytes) = file.looked_at(std::fs::read(&file.path))? {
                entries.extend(environment::entries(&String::from_utf8_lossy(&bytes)));
            }
        }
        Ok(entries)
    }

    /// The index of the entries that stay on this computer, as the files are now.
    pub(super) fn index(&self) -> Result<Arc<Index>, String> {
        type Known = VecDeque<(Vec<Stamp>, Arc<Index>)>;
        static KNOWN: Mutex<Known> = Mutex::new(VecDeque::new());
        // Taken before the files are read: a change meanwhile is seen at the next request.
        let stamps = self.stamps()?;
        let mut known = super::lock(&KNOWN);
        if let Some(at) = known.iter().position(|(had, _)| *had == stamps)
            && let Some(found) = known.remove(at)
        {
            let index = Arc::clone(&found.1);
            known.push_front(found);
            return Ok(index);
        }
        let entries = self.entries()?;
        let index = Arc::new(Index::of(entries.iter().filter(|entry| entry.stays_here())));
        known.push_front((stamps, Arc::clone(&index)));
        known.truncate(INDEXES);
        Ok(index)
    }
}
