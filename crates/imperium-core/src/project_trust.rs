//! Project trust by folder identity, and the consent language servers need.
//!
//! `mcp.trusted_projects` holds paths. `<data>/project-trust.json` adds, for each entry the
//! user trusted through `projects.trust`, what that folder was (device and inode, or volume
//! serial number and file index), so another folder put at the same path later is not trusted.
//! An entry with no record (set by hand, or before this) is trusted by path as before, and has
//! no language-server consent until the user gives it. Only `projects.trust` and
//! `projects.untrust` write the file; the safety floor keeps agents out of it.

use std::path::{Path, PathBuf};

use imperium_config::{Paths, Settings};
use imperium_protocol::methods::ConfigSetParams;
use serde::{Deserialize, Serialize};

use crate::files::folder_identity;
use crate::state::DaemonState;

const FILE: &str = "project-trust.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    path: PathBuf,
    identity: String,
    /// When the user trusted it (and so agreed to language servers), Unix milliseconds.
    trusted_at_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    projects: Vec<Record>,
}

impl Store {
    /// A missing file is empty; one that cannot be read is `None`, and then nothing is trusted.
    fn load(data_dir: &Path) -> Option<Self> {
        match std::fs::read(data_dir.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Self::default()),
            Err(_) => None,
        }
    }

    fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let next = data_dir.join(format!("{FILE}.tmp"));
        std::fs::write(&next, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(next, data_dir.join(FILE))
    }

    fn record(&self, path: &Path) -> Option<&Record> {
        self.projects.iter().find(|record| record.path == path)
    }
}

/// Whether `a` and `b` are the same folder now.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (folder_identity(a), folder_identity(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    }
}

/// The trusted entries that still name the folder they named when they were trusted.
fn standing<'a>(store: &Store, trusted: &'a [PathBuf]) -> Vec<&'a PathBuf> {
    trusted
        .iter()
        .filter(|entry| {
            store.record(entry).is_none_or(|record| {
                folder_identity(entry).is_some_and(|now| now == record.identity)
            })
        })
        .collect()
}

/// The git common folder of the repository or worktree at `folder`, read from its files (no
/// program runs). A worktree counts only when the repository's own record points back at it: a
/// `.git` file alone could name any repository.
fn git_common(folder: &Path) -> Option<PathBuf> {
    let dot = folder.join(".git");
    let meta = std::fs::symlink_metadata(&dot).ok()?;
    if meta.is_dir() {
        return Some(dot);
    }
    if !meta.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let own = folder.join(text.strip_prefix("gitdir:")?.trim());
    let own = own.canonicalize().ok()?;
    let worktrees = own.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let back = std::fs::read_to_string(own.join("gitdir")).ok()?;
    let back = own.join(back.trim()).canonicalize().ok()?;
    (back == dot.canonicalize().ok()?).then(|| worktrees.parent().map(Path::to_path_buf))?
}

/// Whether `folder` is a trusted project: a trusted folder itself (never one inside it), or a
/// worktree of a trusted repository.
fn trusts_in(data_dir: &Path, trusted: &[PathBuf], folder: &Path) -> bool {
    let Some(store) = Store::load(data_dir) else {
        return false;
    };
    let entries = standing(&store, trusted);
    if entries.iter().any(|entry| same_folder(entry, folder)) {
        return true;
    }
    let Some(common) = git_common(folder).and_then(|common| folder_identity(&common)) else {
        return false;
    };
    entries.iter().any(|entry| {
        git_common(entry)
            .and_then(|other| folder_identity(&other))
            .is_some_and(|other| other == common)
    })
}

/// Whether the user agreed to language servers for `folder`: it is trusted, and through a
/// record. A path written into `mcp.trusted_projects` by hand gives no consent.
fn consent_in(data_dir: &Path, trusted: &[PathBuf], folder: &Path) -> bool {
    let Some(store) = Store::load(data_dir) else {
        return false;
    };
    let recorded: Vec<PathBuf> = trusted
        .iter()
        .filter(|entry| store.record(entry).is_some())
        .cloned()
        .collect();
    trusts_in(data_dir, &recorded, folder)
}

/// Whether `folder` is trusted under `settings`.
pub(crate) fn trusts(paths: &Paths, settings: &Settings, folder: &Path) -> bool {
    trusts_in(paths.data_dir(), &settings.mcp.trusted_projects, folder)
}

/// Whether language servers may start for `folder`. Whatever starts one asks this first.
pub(crate) fn lang_consent(paths: &Paths, settings: &Settings, folder: &Path) -> bool {
    consent_in(paths.data_dir(), &settings.mcp.trusted_projects, folder)
}

/// `settings` with `mcp.trusted_projects` narrowed to what holds for `folder`, for code that
/// asks `McpSettings::trusts`.
pub(crate) fn verified(paths: &Paths, settings: &Settings, folder: &Path) -> Settings {
    let mut out = settings.clone();
    out.mcp.trusted_projects = if trusts(paths, settings, folder) {
        vec![folder.to_path_buf()]
    } else {
        Vec::new()
    };
    out
}

fn save_trusted(state: &DaemonState, trusted: &[PathBuf]) -> Result<(), String> {
    let value = serde_json::to_value(trusted).map_err(|error| error.to_string())?;
    let params = ConfigSetParams {
        key: "mcp.trusted_projects".into(),
        value,
    };
    crate::config::set(state, params)
        .map(|_| ())
        .map_err(|error| error.message)
}

/// Records `folder` as trusted now, replacing what was known about an entry for the same folder
/// or path. Returns the list `mcp.trusted_projects` should become.
fn record_trust(
    data_dir: &Path,
    mut trusted: Vec<PathBuf>,
    folder: &Path,
    now_ms: u64,
) -> Result<Vec<PathBuf>, String> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("a project to trust is the full path of an existing folder".into());
    }
    let identity = folder_identity(folder).ok_or("the folder could not be identified")?;
    let mut store = Store::load(data_dir).ok_or("the trust record could not be read")?;
    // An entry already naming this folder, under any spelling, is kept as spelled.
    let entry = match trusted.iter().find(|entry| same_folder(entry, folder)) {
        Some(entry) => entry.clone(),
        None => match trusted.iter().find(|entry| entry.as_path() == folder) {
            Some(entry) => entry.clone(),
            None => {
                trusted.push(folder.to_path_buf());
                folder.to_path_buf()
            }
        },
    };
    store.projects.retain(|record| record.path != entry);
    store.projects.push(Record {
        path: entry,
        identity,
        trusted_at_ms: now_ms,
    });
    store.save(data_dir).map_err(|error| error.to_string())?;
    Ok(trusted)
}

/// `projects.trust`: the user's own call.
pub(crate) fn trust(state: &DaemonState, folder: &str) -> Result<(), String> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    let trusted = state.settings().mcp.trusted_projects.clone();
    let trusted = record_trust(state.paths().data_dir(), trusted, Path::new(folder), now_ms)?;
    save_trusted(state, &trusted)
}

/// `projects.untrust`: drops every entry for `folder`. Its record is kept only while an entry
/// uses it, so a path added back by hand is trusted by path again.
pub(crate) fn untrust(state: &DaemonState, folder: &str) -> Result<(), String> {
    let folder = Path::new(folder);
    let mut trusted = state.settings().mcp.trusted_projects.clone();
    trusted.retain(|entry| !same_folder(entry, folder) && entry != folder);
    save_trusted(state, &trusted)?;
    let data_dir = state.paths().data_dir();
    let mut store = Store::load(data_dir).ok_or("the trust record could not be read")?;
    store
        .projects
        .retain(|record| trusted.contains(&record.path));
    store.save(data_dir).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn trust_is_the_folder_itself_under_any_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let data = folder(dir.path(), "data");
        let project = folder(dir.path(), "project");
        let inside = folder(&project, "inside");
        let trusted = record_trust(&data, Vec::new(), &project, 1).unwrap();
        let again = record_trust(&data, trusted.clone(), &inside.join(".."), 2).unwrap();
        assert_eq!(again, trusted);
        assert!(trusts_in(&data, &trusted, &project));
        assert!(!trusts_in(&data, &trusted, &inside));
        assert!(!trusts_in(&data, &trusted, dir.path()));
    }

    #[test]
    fn another_folder_at_a_recorded_path_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let data = folder(dir.path(), "data");
        let project = folder(dir.path(), "project");
        let by_hand = vec![project.clone()];
        assert!(trusts_in(&data, &by_hand, &project));
        assert!(!consent_in(&data, &by_hand, &project));
        let trusted = record_trust(&data, by_hand, &project, 1).unwrap();
        assert!(consent_in(&data, &trusted, &project));
        // The old folder stays in place elsewhere, so its identity is not reused.
        std::fs::rename(&project, dir.path().join("moved")).unwrap();
        folder(dir.path(), "project");
        assert!(!trusts_in(&data, &trusted, &project));
        assert!(!consent_in(&data, &trusted, &project));
    }

    #[test]
    fn an_unreadable_record_trusts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"not json").unwrap();
        assert!(!trusts_in(
            dir.path(),
            &[dir.path().to_path_buf()],
            dir.path()
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_trusted_folder_is_that_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = folder(dir.path(), "data");
        let project = folder(dir.path(), "project");
        let trusted = record_trust(&data, Vec::new(), &project, 1).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&project, &link).unwrap();
        assert!(trusts_in(&data, &trusted, &link));
    }

    #[test]
    fn a_worktree_is_trusted_only_when_the_repository_points_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = folder(dir.path(), "data");
        let repo = folder(dir.path(), "repo");
        let admin = folder(&repo, ".git/worktrees/fix");
        let worktree = folder(dir.path(), "fix");
        let link = format!("gitdir: {}\n", admin.display());
        std::fs::write(worktree.join(".git"), &link).unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .unwrap();
        let trusted = record_trust(&data, Vec::new(), &repo, 1).unwrap();
        assert!(trusts_in(&data, &trusted, &worktree));
        // A copy of the `.git` file elsewhere borrows nothing.
        let forged = folder(dir.path(), "forged");
        std::fs::write(forged.join(".git"), &link).unwrap();
        assert!(!trusts_in(&data, &trusted, &forged));
        assert!(!trusts_in(&data, &[], &worktree));
    }

    #[test]
    fn language_server_commands_are_the_users_settings() {
        for key in [
            "editor.lang.enabled",
            "editor.lang.servers.x.command",
            "Editor.Lang.Servers.ruff",
        ] {
            assert!(imperium_policy::settings::user_only(key), "{key}");
        }
    }

    /// A client keeps the app open against one running daemon, so what `projects.trust` saved
    /// has to hold there at once, not from the daemon's next start.
    #[tokio::test]
    async fn trust_holds_in_the_running_daemon_and_keeps_earlier_projects() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let settings = imperium_config::load(&paths, None, std::iter::empty())
            .unwrap()
            .settings()
            .unwrap();
        let state = DaemonState::new(paths, settings, None);
        let consents = |project: &Path| lang_consent(state.paths(), &state.settings(), project);
        let first = folder(home.path(), "first");
        let second = folder(home.path(), "second");

        trust(&state, first.to_str().unwrap()).unwrap();
        assert!(consents(&first));
        trust(&state, second.to_str().unwrap()).unwrap();
        assert!(consents(&first) && consents(&second));
        untrust(&state, first.to_str().unwrap()).unwrap();
        assert!(!consents(&first) && consents(&second));
    }
}
