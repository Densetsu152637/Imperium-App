//! Custom agent files for the desktop app: `agent_files.list`, `agent_files.save` and
//! `agent_files.delete`. The files are the ones sessions read (`imperium_extensions::agents`):
//! the user's `<config>/agents/` and a project's `.claude/agents/` and `.imperium/agents/`.
//!
//! Saving checks a file as a session would read it, so a file the app saves is one that loads.
//! A project's files are repository content: they are listed and may be edited, but sessions
//! load them only for a folder in `mcp.trusted_projects`, and `loaded` says which. Nothing here
//! lists, writes or removes through a symbolic link: a repository can point a folder or a file
//! anywhere on the machine. (Sessions skip a project's links too, but they do load a symlinked
//! file of the user's own `agents/` folder; such a file is not listed here, so it cannot be
//! edited or deleted from the app.)
//! The changing calls are the user's own (`rpc/agent_files.rs`).

use std::io::Read;
use std::path::{Path, PathBuf};

use imperium_extensions::agents;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    AgentFileEntry, AgentFileRef, AgentFileScope, AgentFilesDeleteResult, AgentFilesListParams,
    AgentFilesListResult, AgentFilesSaveParams, AgentFilesSaveResult,
};

use crate::state::DaemonState;

/// Longest agent file the engine reads; a bigger one is not loaded.
const MAX_BYTES: u64 = 64 * 1024;
/// How many folders below an `agents/` folder files are looked for.
const MAX_DEPTH: usize = 3;
/// The folder the user's files are in, below the config folder.
const USER_FOLDER: &str = "agents";
/// A project's folders, in the order sessions read them (the later one wins a name).
const PROJECT_FOLDERS: [&str; 2] = [".claude/agents", ".imperium/agents"];
/// Where a project's new files go.
const NEW_PROJECT_FOLDER: &str = ".imperium/agents";

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

/// The folder an environment's project files are in, if it has a local one.
fn project_dir(
    state: &DaemonState,
    environment: Option<&str>,
) -> Result<Option<PathBuf>, ErrorObject> {
    let Some(id) = environment else {
        return Ok(None);
    };
    let env = state
        .environments()
        .find(id)
        .map_err(|error| invalid(error.to_string()))?;
    if env.runtime.is_remote() {
        return Ok(None);
    }
    Ok(env.folders.first().map(PathBuf::from))
}

/// Whether sessions load the agent files of `project`.
fn trusted(state: &DaemonState, project: &Path) -> bool {
    crate::project_trust::trusts(state.paths(), &state.settings(), project)
}

/// What a file's path below its folder may be: up to `MAX_DEPTH + 1` parts of letters, digits,
/// `.`, `_` and `-` (none starting with `.`), the last ending in `.md`.
pub(crate) fn check_file(file: &str) -> Result<(), String> {
    let parts: Vec<&str> = file.split('/').collect();
    if parts.len() > MAX_DEPTH + 1 {
        return Err(format!(
            "{file:?} is more than {MAX_DEPTH} folders deep; sessions do not look there"
        ));
    }
    for part in &parts {
        let fine = !part.is_empty()
            && !part.starts_with('.')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !fine {
            return Err(format!(
                "{file:?} is not a usable file name: use letters, digits, '.', '_' and '-' \
                 (not starting with '.'), with '/' between folders"
            ));
        }
    }
    for part in &parts {
        // Windows names a device, not a file, for these stems with any extension, and drops a
        // trailing dot or space.
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let device = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
            || ["com", "lpt"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|digit| {
                    digit.len() == 1 && digit.chars().all(|c| c.is_ascii_digit())
                })
            });
        if device || part.ends_with('.') || part.ends_with(' ') {
            return Err(format!("{part:?} is a reserved name on Windows"));
        }
    }
    match parts.last() {
        Some(last) if last.len() > ".md".len() && last.ends_with(".md") => Ok(()),
        _ => Err(format!("{file:?} must end in .md")),
    }
}

/// Where a reference points, once checked.
struct Target {
    scope: AgentFileScope,
    /// `agents`, `.claude/agents` or `.imperium/agents`.
    folder: String,
    /// The agents folder.
    root: PathBuf,
    /// What a symbolic link is looked for below: the config folder, or the project.
    base: PathBuf,
    file: String,
    path: PathBuf,
}

fn resolve(state: &DaemonState, target: &AgentFileRef) -> Result<Target, ErrorObject> {
    check_file(&target.file).map_err(invalid)?;
    let (folder, base) = match target.scope {
        AgentFileScope::User => (USER_FOLDER.to_string(), state.config_dir().to_path_buf()),
        AgentFileScope::Project => {
            let project = project_dir(state, target.environment.as_deref())?.ok_or_else(|| {
                invalid(
                    "a project's agent file needs an environment with a folder on this computer",
                )
            })?;
            let folder = target
                .folder
                .clone()
                .unwrap_or_else(|| NEW_PROJECT_FOLDER.to_string());
            if !PROJECT_FOLDERS.contains(&folder.as_str()) {
                return Err(invalid(format!(
                    "{folder:?} is not an agents folder of a project: use {} or {}",
                    PROJECT_FOLDERS[0], PROJECT_FOLDERS[1]
                )));
            }
            (folder, project)
        }
    };
    let root = base.join(&folder);
    let path = root.join(&target.file);
    Ok(Target {
        scope: target.scope,
        folder,
        root,
        base,
        file: target.file.clone(),
        path,
    })
}

/// Why `target` may not be written or removed, or `None`: a symbolic link on the way, or
/// something that is not a regular file there.
fn unsafe_target(target: &Target) -> Option<String> {
    let parent = target.path.parent().unwrap_or(&target.root);
    if agents::is_linked_below(parent, &target.base) {
        return Some(format!(
            "{} is reached through a symbolic link, so it is left alone",
            target.root.display()
        ));
    }
    match std::fs::symlink_metadata(&target.path) {
        Ok(meta) if meta.file_type().is_symlink() => Some(format!(
            "{} is a symbolic link, so it is left alone",
            target.path.display()
        )),
        Ok(meta) if !meta.is_file() => Some(format!(
            "{} is not a regular file, so it is left alone",
            target.path.display()
        )),
        _ => None,
    }
}

/// The `.md` files below `dir`, as paths below it with `/`, sorted. Links are not followed.
fn files_below(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let shown = format!("{prefix}{name}");
        if kind.is_dir() {
            if depth < MAX_DEPTH {
                files_below(&entry.path(), &format!("{shown}/"), depth + 1, out);
            }
        } else if kind.is_file() && name.ends_with(".md") {
            out.push(shown);
        }
    }
    if depth == 0 {
        out.sort();
    }
}

/// Reads one file into an entry. A file that cannot be read as an agent has a `problem`.
fn read_entry(target: &Target, loaded: bool) -> AgentFileEntry {
    let origin = match target.scope {
        AgentFileScope::User => "user",
        AgentFileScope::Project => "project",
    };
    let mut entry = AgentFileEntry {
        scope: target.scope,
        folder: target.folder.clone(),
        file: target.file.clone(),
        path: target.path.display().to_string(),
        text: String::new(),
        name: None,
        description: None,
        tools: None,
        model: None,
        problem: None,
        ignored_keys: Vec::new(),
        loaded: false,
        editable: check_file(&target.file).is_ok(),
    };
    let text = match read_capped(&target.path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            entry.problem = Some(format!(
                "over {} KiB, so sessions skip it",
                MAX_BYTES / 1024
            ));
            return entry;
        }
        Err(error) => {
            entry.problem = Some(error.to_string());
            return entry;
        }
    };
    entry.text = text;
    match agents::parse(&entry.text, origin, &target.path) {
        Ok((agent, ignored)) => {
            entry.name = Some(agent.name);
            entry.description = Some(agent.description);
            entry.tools = if agent.no_tools {
                Some(Vec::new())
            } else {
                agent.tools
            };
            entry.model = agent.model;
            entry.ignored_keys = ignored;
            entry.loaded = loaded;
        }
        Err(problem) => entry.problem = Some(problem),
    }
    entry
}

/// Reads every file of one folder.
fn read_folder(
    scope: AgentFileScope,
    folder: &str,
    root: &Path,
    base: &Path,
    loaded: bool,
    problems: &mut Vec<String>,
) -> Vec<AgentFileEntry> {
    let mut found = Vec::new();
    if agents::is_linked_below(root, base) {
        if root.exists() {
            problems.push(format!(
                "{} is reached through a symbolic link, so its files are not shown",
                root.display()
            ));
        }
        return found;
    }
    let mut files = Vec::new();
    files_below(root, "", 0, &mut files);
    for file in files {
        let path = root.join(&file);
        let target = Target {
            scope,
            folder: folder.to_string(),
            root: root.to_path_buf(),
            base: base.to_path_buf(),
            file,
            path,
        };
        found.push(read_entry(&target, loaded));
    }
    found
}

/// `agent_files.list`.
pub(crate) fn list(
    state: &DaemonState,
    params: AgentFilesListParams,
) -> Result<AgentFilesListResult, ErrorObject> {
    let mut problems = Vec::new();
    let user_dir = state.config_dir().join(USER_FOLDER);
    let mut files = read_folder(
        AgentFileScope::User,
        USER_FOLDER,
        &user_dir,
        state.config_dir(),
        true,
        &mut problems,
    );
    let project = project_dir(state, params.environment.as_deref())?;
    let project_trusted = project.as_deref().is_some_and(|dir| trusted(state, dir));
    if let Some(project) = &project {
        for folder in PROJECT_FOLDERS {
            files.extend(read_folder(
                AgentFileScope::Project,
                folder,
                &project.join(folder),
                project,
                project_trusted,
                &mut problems,
            ));
        }
    }
    Ok(AgentFilesListResult {
        files,
        user_dir: user_dir.display().to_string(),
        project_dir: project.map(|dir| dir.display().to_string()),
        project_trusted,
        problems,
    })
}

/// `agent_files.save`.
pub(crate) fn save(
    state: &DaemonState,
    params: AgentFilesSaveParams,
) -> Result<AgentFilesSaveResult, ErrorObject> {
    let target = resolve(state, &params.target)?;
    let refused = |problems: Vec<String>| AgentFilesSaveResult {
        saved: false,
        problems,
        file: None,
    };
    let mut problems = Vec::new();
    if params.text.len() as u64 > MAX_BYTES {
        problems.push(format!(
            "The file is over {} KiB, which sessions do not read.",
            MAX_BYTES / 1024
        ));
    }
    let origin = match target.scope {
        AgentFileScope::User => "user",
        AgentFileScope::Project => "project",
    };
    let name = match agents::parse(&params.text, origin, &target.path) {
        Ok((agent, _)) => Some(agent.name),
        Err(problem) => {
            problems.push(capitalised(&problem));
            None
        }
    };
    let exists = std::fs::symlink_metadata(&target.path).is_ok();
    if params.create && exists {
        problems.push(format!("A file named {} already exists.", target.file));
    }
    if !params.create && !exists {
        problems.push(format!("There is no file named {} to change.", target.file));
    }
    if let Some(problem) = unsafe_target(&target) {
        problems.push(capitalised(&problem));
    }
    // Two files of one folder with one name: sessions keep the first by path and skip the other.
    if let Some(name) = &name {
        let mut found = Vec::new();
        files_below(&target.root, "", 0, &mut found);
        for other in found.iter().filter(|other| **other != target.file) {
            let other_path = target.root.join(other);
            let same = read_capped(&other_path)
                .ok()
                .flatten()
                .and_then(|text| agents::parse(&text, origin, &other_path).ok())
                .is_some_and(|(agent, _)| agent.name == *name);
            if same {
                problems.push(format!("{other} already defines an agent named {name}."));
            }
        }
    }
    if !problems.is_empty() {
        return Ok(refused(problems));
    }
    write_atomically(&target.path, &params.text).map_err(|error| {
        ErrorObject::new(
            codes::INTERNAL_ERROR,
            format!("could not write {}: {error}", target.path.display()),
        )
    })?;
    let loaded = match target.scope {
        AgentFileScope::User => true,
        AgentFileScope::Project => trusted(state, &target.base),
    };
    tracing::info!(path = %target.path.display(), "a client saved an agent file");
    Ok(AgentFilesSaveResult {
        saved: true,
        problems,
        file: Some(read_entry(&target, loaded)),
    })
}

/// `agent_files.delete`.
pub(crate) fn delete(
    state: &DaemonState,
    target: AgentFileRef,
) -> Result<AgentFilesDeleteResult, ErrorObject> {
    let target = resolve(state, &target)?;
    if std::fs::symlink_metadata(&target.path).is_err() {
        return Ok(AgentFilesDeleteResult { removed: false });
    }
    if let Some(problem) = unsafe_target(&target) {
        return Err(invalid(problem));
    }
    std::fs::remove_file(&target.path).map_err(|error| {
        ErrorObject::new(
            codes::INTERNAL_ERROR,
            format!("could not remove {}: {error}", target.path.display()),
        )
    })?;
    tracing::info!(path = %target.path.display(), "a client deleted an agent file");
    Ok(AgentFilesDeleteResult { removed: true })
}

/// Writes `text` to `path` through a sibling file that is renamed over it, so a failed write
/// leaves the old file whole. The sibling does not end in `.md`, so no session reads it.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A name nobody planted, created only if nothing is there (`create_new` opens with O_EXCL
    // and never follows a link), so a link left as `<name>.saving` is not written through.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(
        ".{}-{nanos:x}-{}.saving",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let temp = PathBuf::from(temp);
    let cleanup = |error: std::io::Error| {
        let _ = std::fs::remove_file(&temp);
        error
    };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    file.write_all(text.as_bytes()).map_err(cleanup)?;
    drop(file);
    let regular = std::fs::symlink_metadata(&temp).is_ok_and(|meta| meta.file_type().is_file());
    if !regular {
        return Err(cleanup(std::io::Error::other(
            "the temporary file is not a regular file",
        )));
    }
    std::fs::rename(&temp, path).map_err(cleanup)
}

/// The file's text, read through the size cap: `None` when it is over [`MAX_BYTES`].
fn read_capped(path: &Path) -> std::io::Result<Option<String>> {
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)?;
    Ok((text.len() as u64 <= MAX_BYTES).then_some(text))
}

/// `problem` with a capital first letter and a final full stop, as the form lists it.
fn capitalised(problem: &str) -> String {
    let mut chars = problem.chars();
    let first: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    let text = format!("{first}{}", chars.as_str());
    if text.ends_with('.') {
        text
    } else {
        format!("{text}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_plain_and_end_in_md() {
        for good in [
            "reviewer.md",
            "team/reviewer.md",
            "a_b-c.1.md",
            "a/b/c/d.md",
        ] {
            assert_eq!(check_file(good), Ok(()), "{good}");
        }
        for bad in [
            "",
            ".md",
            "reviewer",
            "reviewer.txt",
            "../x.md",
            "a/../x.md",
            "/x.md",
            "a//b.md",
            ".hidden.md",
            "a b.md",
            "a\\b.md",
            "C:x.md",
            "a/b/c/d/e.md",
        ] {
            assert!(check_file(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn windows_device_names_and_trailing_dots_are_refused() {
        for bad in [
            "con.md",
            "CON.md",
            "prn.md",
            "aux.md",
            "nul.md",
            "Nul.txt.md",
            "com1.md",
            "COM9.md",
            "com0.md",
            "lpt1.md",
            "LPT0.md",
            "a/aux.md",
            "con/a.md",
            "a./b.md",
            "con.x.md",
        ] {
            assert!(check_file(bad).is_err(), "{bad}");
        }
        for good in [
            "com10.md",
            "console.md",
            "comx.md",
            "lpt.md",
            "a.con.md",
            "auxiliary.md",
        ] {
            assert_eq!(check_file(good), Ok(()), "{good}");
        }
    }

    #[test]
    fn a_problem_reads_as_a_sentence() {
        assert_eq!(
            capitalised("the front matter has no name"),
            "The front matter has no name."
        );
        assert_eq!(capitalised("Done."), "Done.");
    }
}
