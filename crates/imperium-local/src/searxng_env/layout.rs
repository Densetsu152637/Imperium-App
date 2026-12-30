//! Where an install lives on disk, and the records of what is installed.

use super::pins::{commit12, valid_commit};
use imperium_api::fs::replace_file;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;

/// The folder everything lives in.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("runtimes").join("searxng")
}

/// The folder of the install of `commit`.
pub fn version_dir(data_dir: &Path, commit: &str) -> PathBuf {
    root(data_dir).join(commit12(commit))
}

/// The virtual environment of the install of `commit`.
pub fn venv_dir(data_dir: &Path, commit: &str) -> PathBuf {
    version_dir(data_dir, commit).join("venv")
}

/// The unpacked SearXNG source of the install of `commit`.
pub fn src_dir(data_dir: &Path, commit: &str) -> PathBuf {
    version_dir(data_dir, commit).join("src")
}

/// The launcher script of the install of `commit`, which both servers are started from.
pub fn launcher_path(data_dir: &Path, commit: &str) -> PathBuf {
    version_dir(data_dir, commit).join("imperium_searxng.py")
}

/// The Python of a virtual environment.
pub fn venv_python(venv: &Path) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

/// Where the running instance keeps `settings.yml`, `instance.json` and `suspensions.json`.
pub fn run_dir(data_dir: &Path) -> PathBuf {
    root(data_dir).join("run")
}

pub(super) fn active_path(data_dir: &Path) -> PathBuf {
    root(data_dir).join("active.json")
}

/// The server an install runs SearXNG under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Serve {
    Granian,
    Waitress,
}

impl Serve {
    /// The `--serve` value the launcher takes.
    pub fn name(self) -> &'static str {
        match self {
            Serve::Granian => "granian",
            Serve::Waitress => "waitress",
        }
    }
}

/// What an install recorded about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Managed {
    /// `native`: WSL2 mode is a separate stage.
    pub mode: String,
    pub commit: String,
    pub python: String,
    /// The server that passed the smoke test.
    pub serve: Serve,
    pub archive_sha256: String,
    pub launcher_sha256: String,
    pub lock_sha256: String,
    pub uv_version: String,
    /// Always `downloaded`: the pinned uv, never one found on the machine.
    pub uv_source: String,
}

/// The install in use and the one kept before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Active {
    pub commit: String,
    #[serde(default)]
    pub previous: Option<String>,
}

pub(super) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub(super) fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    replace_file(path, path.with_extension("tmp"), bytes)
}

/// The record of the install of `commit`, when it is complete and its launcher is there.
pub fn read_managed(data_dir: &Path, commit: &str) -> Option<Managed> {
    if !valid_commit(commit) {
        return None;
    }
    let record: Managed = read_json(&version_dir(data_dir, commit).join("managed.json"))?;
    (record.commit == commit && launcher_path(data_dir, commit).is_file()).then_some(record)
}

/// The install in use and the one before it; `None` before the first, or when the file is
/// unreadable or names something that is not a commit.
pub fn read_active(data_dir: &Path) -> Option<Active> {
    let active: Active = read_json(&active_path(data_dir))?;
    (valid_commit(&active.commit) && active.previous.as_deref().is_none_or(valid_commit))
        .then_some(active)
}

/// The install in use, when there is one and it is complete.
pub fn managed(data_dir: &Path) -> Option<Managed> {
    read_managed(data_dir, &read_active(data_dir)?.commit)
}

/// Every complete install, by commit.
pub fn installed(data_dir: &Path) -> Vec<Managed> {
    let mut found: Vec<Managed> = std::fs::read_dir(root(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| read_json::<Managed>(&entry.path().join("managed.json")))
        .filter(|record| read_managed(data_dir, &record.commit).is_some())
        .collect();
    found.sort_by(|a, b| a.commit.cmp(&b.commit));
    found
}
