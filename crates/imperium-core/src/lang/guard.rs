//! What the user decided about a project's language servers, and what its build files looked like
//! when the user last accepted them. Kept in the data folder's `lsp-approvals.json`; only the
//! app's own calls change an answer. An unreadable file refuses every server.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use imperium_lsp::exec_files;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) use crate::state::protect::LANG_APPROVALS_FILE as FILE;
/// A larger build file is compared by its size alone.
const MAX_HASHED: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Paused {
    pub(super) reason: String,
    #[serde(default)]
    pub(super) files: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Project {
    /// The build files the user's servers were started over, by path.
    #[serde(default)]
    baseline: Option<BTreeMap<String, String>>,
    #[serde(default)]
    paused: Option<Paused>,
    /// Servers that may run the project's build code. None by default.
    #[serde(default)]
    build_code: BTreeSet<String>,
    #[serde(default)]
    denied: BTreeSet<String>,
    /// Approved programs inside the project, each with the hash the user saw.
    #[serde(default)]
    programs: BTreeMap<String, String>,
}

type Store = BTreeMap<String, Project>;

static LOCK: Mutex<()> = Mutex::new(());

fn key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

fn load(data: &Path) -> Result<Store, String> {
    match std::fs::read(data.join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| format!("{FILE} is unreadable: no language server is started")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Store::new()),
        Err(_) => Err(format!(
            "{FILE} cannot be read: no language server is started"
        )),
    }
}

fn edit<T>(data: &Path, root: &Path, work: impl FnOnce(&mut Project) -> T) -> Result<T, String> {
    let _one = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut store = load(data)?;
    let out = work(store.entry(key(root)).or_default());
    let failed = |_| format!("could not save {FILE}");
    let bytes = serde_json::to_vec_pretty(&store).map_err(|_| format!("could not save {FILE}"))?;
    std::fs::create_dir_all(data).map_err(failed)?;
    let next = data.join(format!("{FILE}.new"));
    std::fs::write(&next, bytes).map_err(failed)?;
    std::fs::rename(&next, data.join(FILE)).map_err(failed)?;
    Ok(out)
}

fn read<T>(data: &Path, root: &Path, work: impl FnOnce(&Project) -> T) -> Result<T, String> {
    let store = load(data)?;
    Ok(match store.get(&key(root)) {
        Some(project) => work(project),
        None => work(&Project::default()),
    })
}

#[cfg(test)]
thread_local! {
    static DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Which files a comparison reads again.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Read {
    /// Every one: at a start and at the end of a command, where a forged time must not pass.
    All,
    /// Those whose length or modification time moved since they were last read.
    Touched,
}

type Seen = BTreeMap<std::path::PathBuf, (u64, std::time::SystemTime, String)>;

static SEEN: Mutex<Seen> = Mutex::new(BTreeMap::new());

/// The SHA-256 of the whole file, read in pieces.
fn digest(path: &Path) -> String {
    #[cfg(test)]
    DIGESTS.set(DIGESTS.get() + 1);
    let mut sha = Sha256::new();
    let hashed = std::fs::File::open(path).and_then(|mut file| {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let read = std::io::Read::read(&mut file, &mut buffer)?;
            if read == 0 {
                return Ok(());
            }
            sha.update(&buffer[..read]);
        }
    });
    match hashed {
        Ok(()) => sha
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        Err(_) => "gone".to_owned(),
    }
}

fn hash(path: &Path, read: Read) -> String {
    let meta = std::fs::metadata(path).ok();
    let stamp = meta
        .as_ref()
        .and_then(|meta| Some((meta.len(), meta.modified().ok()?)));
    if read == Read::Touched
        && let Some((len, modified)) = stamp
        && let Some((seen_len, seen_modified, hash)) = SEEN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
        && *seen_len == len
        && *seen_modified == modified
    {
        return hash.clone();
    }
    // What a server loads from `node_modules` is code: always compared by its bytes.
    let code = path
        .components()
        .any(|part| part.as_os_str() == "node_modules")
        && path.extension().is_some_and(|ext| ext != "json");
    let size = meta.map_or(0, |meta| meta.len());
    if size > MAX_HASHED && !code {
        return format!("size:{size}");
    }
    let hash = digest(path);
    if let Some((len, modified)) = stamp {
        SEEN.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_path_buf(), (len, modified, hash.clone()));
    }
    hash
}

fn name(relative: &Path) -> String {
    relative.to_string_lossy().replace('\\', "/")
}

/// Whether any server may run the project's build code.
fn builds(data: &Path, root: &Path) -> bool {
    read(data, root, |project| !project.build_code.is_empty()).unwrap_or(false)
}

/// Whether a change to `relative` changes what a language server runs.
pub(super) fn runs(data: &Path, root: &Path, relative: &Path) -> bool {
    exec_files::affects_build(relative)
        || (builds(data, root) && exec_files::is_build_source(root, relative))
}

fn current(data: &Path, root: &Path, read: Read) -> BTreeMap<String, String> {
    let sources = if builds(data, root) {
        exec_files::build_sources(root)
    } else {
        Vec::new()
    };
    exec_files::scan(root)
        .iter()
        .chain(&sources)
        .map(|relative| (name(relative), hash(&root.join(relative), read)))
        .collect()
}

/// The projects whose build files are on record and not paused yet.
pub(super) fn watched(data: &Path) -> Vec<PathBuf> {
    load(data)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, project)| project.baseline.is_some() && project.paused.is_none())
        .map(|(root, _)| PathBuf::from(root))
        .collect()
}

pub(super) fn paused(data: &Path, root: &Path) -> Result<Option<Paused>, String> {
    read(data, root, |project| project.paused.clone())
}

pub(super) fn denied(data: &Path, root: &Path, server: &str) -> Result<bool, String> {
    read(data, root, |project| project.denied.contains(server))
}

pub(super) fn build_code(data: &Path, root: &Path, server: &str) -> bool {
    read(data, root, |project| project.build_code.contains(server)).unwrap_or(false)
}

pub(super) fn set_build_code(
    data: &Path,
    root: &Path,
    server: &str,
    enabled: bool,
) -> Result<(), String> {
    // Allowing build code accepts its sources as they are now; without it they are not compared.
    let sources: Vec<(String, String)> = if enabled {
        exec_files::build_sources(root)
            .iter()
            .map(|relative| (name(relative), hash(&root.join(relative), Read::All)))
            .collect()
    } else {
        Vec::new()
    };
    edit(data, root, |project| {
        if enabled {
            project.build_code.insert(server.to_owned());
        } else {
            project.build_code.remove(server);
        }
        let none = project.build_code.is_empty();
        if let Some(baseline) = &mut project.baseline {
            if none {
                baseline.retain(|path, _| exec_files::affects_build(Path::new(path)));
            }
            for (path, hash) in sources {
                baseline.entry(path).or_insert(hash);
            }
        }
    })
}

pub(super) fn consent(data: &Path, root: &Path, server: &str, allow: bool) -> Result<(), String> {
    edit(data, root, |project| {
        if allow {
            project.denied.remove(server);
        } else {
            project.denied.insert(server.to_owned());
        }
    })
}

/// Records what the build files are now, unless a record exists.
pub(super) fn start_baseline(data: &Path, root: &Path) -> Result<(), String> {
    if read(data, root, |project| project.baseline.is_some())? {
        return Ok(());
    }
    let now = current(data, root, Read::All);
    edit(data, root, |project| {
        project.baseline.get_or_insert(now);
    })
}

/// The build files that differ from the record; empty when there is none, or already paused.
pub(super) fn changed(data: &Path, root: &Path, read_again: Read) -> Result<Vec<String>, String> {
    let Some(before) = read(data, root, |project| {
        project
            .paused
            .is_none()
            .then(|| project.baseline.clone())
            .flatten()
    })?
    else {
        return Ok(Vec::new());
    };
    let now = current(data, root, read_again);
    let mut changed: BTreeSet<&String> = now
        .iter()
        .filter(|(path, hash)| before.get(*path) != Some(hash))
        .map(|(path, _)| path)
        .collect();
    let gone: Vec<&String> = before
        .keys()
        .filter(|path| !now.contains_key(*path))
        .collect();
    let covered = listed_elsewhere(root, &before, &now, &gone);
    changed.extend(gone.into_iter().filter(|path| !covered.contains(*path)));
    let changed: Vec<String> = changed.into_iter().cloned().collect();
    if changed.is_empty() && !covered.is_empty() {
        // Once: failing to save only means it is worked out again.
        let _ = edit(data, root, |project| {
            if let Some(baseline) = &mut project.baseline {
                baseline.retain(|path, _| !covered.contains(path));
            }
        });
    }
    Ok(changed)
}

/// Of `gone`, the files of a linked package that is now listed once, under another of its links.
/// A record made before that holds it once for every link.
fn listed_elsewhere(
    root: &Path,
    before: &BTreeMap<String, String>,
    now: &BTreeMap<String, String>,
    gone: &[&String],
) -> BTreeSet<String> {
    let real = |path: &str| {
        path.split('/')
            .any(|part| part == "node_modules")
            .then(|| std::fs::canonicalize(root.join(path)).ok())
            .flatten()
    };
    if gone.is_empty() {
        return BTreeSet::new();
    }
    let listed: BTreeMap<std::path::PathBuf, &String> = now
        .iter()
        .filter_map(|(path, hash)| Some((real(path)?, hash)))
        .collect();
    gone.iter()
        .filter(|path| {
            real(path)
                .and_then(|real| listed.get(&real))
                .is_some_and(|hash| before.get(**path) == Some(*hash))
        })
        .map(|path| (*path).clone())
        .collect()
}

pub(super) fn pause(data: &Path, root: &Path, paused: Paused) -> Result<(), String> {
    edit(data, root, |project| {
        project.paused.get_or_insert(paused);
    })
}

/// The user accepted the project as it is now.
pub(super) fn resume(data: &Path, root: &Path) -> Result<(), String> {
    let now = current(data, root, Read::All);
    edit(data, root, |project| {
        project.paused = None;
        project.baseline = Some(now);
    })
}

/// The user's own save of `path` is accepted.
pub(super) fn accept(data: &Path, root: &Path, path: &Path) -> Result<(), String> {
    let Ok(relative) = path.strip_prefix(root) else {
        return Ok(());
    };
    if !runs(data, root, relative) || !read(data, root, |project| project.baseline.is_some())? {
        return Ok(());
    }
    let now = hash(path, Read::All);
    edit(data, root, |project| {
        if let Some(baseline) = &mut project.baseline {
            baseline.insert(name(relative), now);
        }
    })
}

/// A program inside the project, as a path that is compared and stored.
fn inside_project(root: &Path, program: &Path) -> Result<PathBuf, String> {
    let program = root.join(program);
    if !imperium_lsp::inside(root, &program) || !program.is_file() {
        return Err("name a program file inside the project".into());
    }
    Ok(program)
}

/// Whether the user approved `program` as it is now.
pub(super) fn approved(data: &Path, root: &Path, program: &Path) -> bool {
    let Ok(program) = inside_project(root, program) else {
        return false;
    };
    let now = digest(&program);
    read(data, root, |project| {
        project.programs.get(&key(&program)) == Some(&now)
    })
    .unwrap_or(false)
}

pub(super) fn approve(data: &Path, root: &Path, program: &Path, seen: &str) -> Result<(), String> {
    let program = inside_project(root, program)?;
    if digest(&program) != seen {
        return Err("the program changed since it was shown: look again".into());
    }
    edit(data, root, |project| {
        project.programs.insert(key(&program), seen.to_owned());
    })
}

/// The hash a dialog shows for `program`.
pub(super) fn program_hash(program: &Path) -> String {
    digest(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders(tag: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("lsp-guard-{tag}-{}", std::process::id()));
        let (data, root) = (base.join("data"), base.join("project"));
        std::fs::create_dir_all(&root).unwrap();
        (data, root)
    }

    #[test]
    fn a_changed_build_script_is_found_until_resume_and_a_saved_one_is_not() {
        let (data, root) = folders("change");
        std::fs::write(root.join("build.rs"), "a").unwrap();
        start_baseline(&data, &root).unwrap();
        assert!(changed(&data, &root, Read::All).unwrap().is_empty());
        std::fs::write(root.join("build.rs"), "b").unwrap();
        accept(&data, &root, &root.join("build.rs")).unwrap();
        assert!(changed(&data, &root, Read::All).unwrap().is_empty());
        std::fs::write(root.join("build.rs"), "c").unwrap();
        assert_eq!(changed(&data, &root, Read::All).unwrap(), ["build.rs"]);
        let reason = Paused {
            reason: "changed".into(),
            files: Vec::new(),
        };
        pause(&data, &root, reason).unwrap();
        // Kept on disk, so a restarted daemon is still paused.
        assert!(paused(&data, &root).unwrap().is_some());
        resume(&data, &root).unwrap();
        assert!(paused(&data, &root).unwrap().is_none());
        assert!(changed(&data, &root, Read::All).unwrap().is_empty());
    }

    #[test]
    fn an_approval_is_bound_to_the_bytes_and_build_code_is_off() {
        let (data, root) = folders("approve");
        let program = root.join("server");
        std::fs::write(&program, "one").unwrap();
        assert!(!approved(&data, &root, &program));
        assert!(approve(&data, &root, &program, "wrong").is_err());
        approve(&data, &root, &program, &program_hash(&program)).unwrap();
        assert!(approved(&data, &root, &program));
        std::fs::write(&program, "two").unwrap();
        assert!(!approved(&data, &root, &program));
        // A large program is compared by its bytes too, not by its length.
        std::fs::write(&program, vec![1u8; 5 * 1024 * 1024]).unwrap();
        approve(&data, &root, &program, &program_hash(&program)).unwrap();
        std::fs::write(&program, vec![2u8; 5 * 1024 * 1024]).unwrap();
        assert!(!approved(&data, &root, &program));
        assert!(!build_code(&data, &root, "rust-analyzer"));
        set_build_code(&data, &root, "rust-analyzer", true).unwrap();
        assert!(build_code(&data, &root, "rust-analyzer"));
    }

    #[test]
    fn an_unreadable_store_refuses() {
        let (data, root) = folders("broken");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join(FILE), "{").unwrap();
        assert!(paused(&data, &root).is_err());
    }

    #[test]
    fn a_large_program_is_approved_by_its_bytes_not_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let (data, root) = (dir.path().join("data"), dir.path().join("project"));
        std::fs::create_dir_all(&root).unwrap();
        let program = PathBuf::from("server");
        std::fs::write(root.join(&program), vec![1_u8; 5 * 1024 * 1024]).unwrap();
        approve(&data, &root, &program, &program_hash(&root.join(&program))).unwrap();
        assert!(approved(&data, &root, &program));
        std::fs::write(root.join(&program), vec![2_u8; 5 * 1024 * 1024]).unwrap();
        assert!(!approved(&data, &root, &program));
    }

    #[test]
    fn a_sweep_between_changes_reads_nothing_again() {
        let home = tempfile::tempdir().unwrap();
        let (data, root) = (home.path().join("data"), home.path().join("project"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("build.rs"), "fn main() {}").unwrap();
        start_baseline(&data, &root).unwrap();
        let read = DIGESTS.get();
        for _ in 0..2 {
            assert!(changed(&data, &root, Read::Touched).unwrap().is_empty());
        }
        assert_eq!(DIGESTS.get(), read);
        std::fs::write(root.join("build.rs"), "fn main() { loop {} }").unwrap();
        assert_eq!(changed(&data, &root, Read::Touched).unwrap(), ["build.rs"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_record_that_holds_a_linked_compiler_once_per_link_does_not_pause() {
        let home = tempfile::tempdir().unwrap();
        let (data, root) = (home.path().join("data"), home.path().join("project"));
        let store = root.join(".store/typescript/lib");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("tsserver.js"), "a").unwrap();
        for package in ["a", "b"] {
            let modules = root.join(package).join("node_modules");
            std::fs::create_dir_all(&modules).unwrap();
            std::os::unix::fs::symlink(root.join(".store/typescript"), modules.join("typescript"))
                .unwrap();
        }
        start_baseline(&data, &root).unwrap();
        let copy = "b/node_modules/typescript/lib/tsserver.js";
        edit(&data, &root, |project| {
            let baseline = project.baseline.as_mut().unwrap();
            assert!(!baseline.contains_key(copy));
            let first = baseline["a/node_modules/typescript/lib/tsserver.js"].clone();
            baseline.insert(copy.to_owned(), first);
        })
        .unwrap();
        assert!(changed(&data, &root, Read::All).unwrap().is_empty());
    }
}
