//! The team repository (`team.join`, `team.pull`, `team.status`, `team.leave`).
//!
//! The repository is someone else's content. It is fetched into a bare repository, so nothing is
//! ever checked out: no hook, filter or submodule of it can run, and a link in it is only an
//! entry to refuse. Only `https`, `ssh` and `file` are spoken. What passes validation is copied
//! into `<config>/team.toml`, so an unreachable remote or a damaged repository leaves the last
//! good copy in use.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_config::{
    TEAM_PREVIOUS_FILE, TeamAccepted, TeamCopy, TeamMark, apply_team, apply_team_file, team_rules,
    team_warnings,
};
use imperium_protocol::methods::{ProposalKind, TeamIgnoreParams, TeamRule, TeamStatusResult};
use serde::{Deserialize, Serialize};

use crate::state::DaemonState;
use crate::state::protect::{SIGNERS_FILE, TEAM_CHECKOUT_DIR, TEAM_FILE};

/// The proposal that changes who may sign.
const SIGNING_UNIT: &str = "team.signing";

/// How often a joined daemon fetches.
pub(crate) const PULL_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// A copy older than this is said to be stale.
const STALE_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_FILE: u64 = 1024 * 1024;
pub(crate) const REPO: &str = "repo";

/// Runs git in a folder with these arguments. Tests give a recording double.
pub(crate) type Git<'a> = &'a dyn Fn(&Path, &[&str]) -> Result<Vec<u8>, String>;

/// The real git: the daemon's hardened command with only the three transports, no prompts and no
/// links written.
pub(crate) fn system_git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = crate::safe_git::command(dir);
    command
        .args([
            "-c",
            "core.symlinks=false",
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=60",
        ])
        .args(args)
        .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=20",
        );
    crate::safe_git::run(&mut command).map_err(|error| {
        if error.starts_with("could not run git") {
            "a team needs git, and it could not be run: install git".to_string()
        } else {
            error
        }
    })
}

/// Serialises every change to the team file and the repository.
static LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `<config>/team.toml`: what was joined and the last good copy of it.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct TeamFile {
    pub url: String,
    pub name: String,
    pub commit: String,
    /// Unix seconds of the last fetch that passed validation.
    pub pulled_at: u64,
    /// Why the last pull kept the earlier copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// The text of `settings.toml`, `extensions.toml` and `environments.toml`; empty when the
    /// repository has none.
    #[serde(default)]
    pub settings: String,
    #[serde(default)]
    pub extensions: String,
    #[serde(default)]
    pub environments: String,
    /// The environment templates the user accepted.
    #[serde(default)]
    pub templates: Vec<crate::team_content::ApprovedTemplate>,
    /// What the user accepted of the repository's proposals.
    #[serde(default)]
    pub accepted: Vec<TeamAccepted>,
    /// The team rules the user turned off.
    #[serde(default)]
    pub ignored: Vec<TeamMark>,
    /// What signing is trusted; only the user widens it.
    #[serde(default)]
    pub require_signed: bool,
    #[serde(default)]
    pub signers: String,
    /// What the repository asks to trust instead, waiting for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offered: Option<crate::team_sign::Signing>,
}

/// The repository root's `team.toml`.
#[derive(Debug, Deserialize)]
struct Manifest {
    format: u32,
    name: String,
    #[serde(default)]
    require_signed: bool,
    #[serde(default)]
    allowed_signers: Option<String>,
}

/// Where the daemon keeps the team.
#[derive(Debug, Clone)]
pub(crate) struct Folders {
    pub file: PathBuf,
    pub checkout: PathBuf,
    pub signers: PathBuf,
}

impl Folders {
    pub(crate) fn new(config: &Path, data: &Path) -> Self {
        Self {
            file: config.join(TEAM_FILE),
            signers: config.join(SIGNERS_FILE),
            checkout: data.join(TEAM_CHECKOUT_DIR),
        }
    }
}

pub(crate) fn folders(state: &DaemonState) -> Folders {
    Folders::new(state.paths().config_dir(), state.paths().data_dir())
}

/// The settings the files give, without the team layer.
pub(crate) fn files_only(state: &DaemonState) -> Result<imperium_config::Settings, String> {
    imperium_config::load(state.paths(), None, std::env::vars())
        .and_then(|config| config.settings())
        .map_err(|error| error.to_string())
}

/// Puts the team layer as it is now into the running daemon: settings, budgets and rules.
pub(crate) fn apply_live(state: &DaemonState) -> Result<(), String> {
    crate::sync::reload(state)
}

/// After a join, pull or leave: proposes what waits for the user and applies the rest.
pub(crate) fn refresh(state: &DaemonState) -> Result<(), String> {
    let team = read(&folders(state))?;
    let (source, waiting) = match &team {
        Some(team) => {
            let mut settings = files_only(state)?;
            let waiting = match apply_team_file(state.paths().config_dir(), &mut settings) {
                Some((_, outcome)) => outcome.waiting,
                None => Vec::new(),
            };
            for warning in team_warnings(&team.settings) {
                tracing::warn!("{warning}");
            }
            (source_of(team), waiting)
        }
        None => (String::new(), Vec::new()),
    };
    crate::sync::record_team(state, &source, waiting)?;
    if let Some(TeamFile {
        offered: Some(offered),
        require_signed,
        signers,
        ..
    }) = &team
    {
        crate::sync::propose_team(
            state,
            &source,
            ProposalKind::Setting,
            (SIGNING_UNIT, ""),
            Some(serde_json::json!({"require_signed": require_signed, "signers": signers})),
            serde_json::to_value(offered).map_err(|error| error.to_string())?,
            Some("Changes who may sign the team's settings.".into()),
        )?;
    }
    if let Some(team) = &team {
        // A failure here must not keep the narrowing settings below from applying.
        if let Err(error) = crate::team_content::refresh(state, &source, team) {
            tracing::warn!("could not take in the team's extensions and templates: {error}");
        }
    }
    apply_live(state)
}

fn copy_of(team: &TeamFile) -> TeamCopy {
    TeamCopy {
        name: team.name.clone(),
        commit: team.commit.clone(),
        settings: team.settings.clone(),
        accepted: team.accepted.clone(),
        ignored: team.ignored.clone(),
    }
}

/// Marks a rule the repository holds as ignored, or clears the mark.
pub(crate) fn set_ignored(folders: &Folders, params: TeamIgnoreParams) -> Result<(), String> {
    let mark = TeamMark {
        spelling: params.spelling,
        tool: params.tool,
        pattern: params.pattern,
        action: params.action,
    };
    let _lock = lock();
    let mut team = read(folders)?.ok_or("not in a team")?;
    if params.ignored && !team_rules(&copy_of(&team)).iter().any(|r| r.mark == mark) {
        return Err("the team holds no such rule".into());
    }
    team.ignored.retain(|old| *old != mark);
    if params.ignored {
        team.ignored.push(mark);
    }
    write(folders, &team)
}

pub(crate) fn source_of(team: &TeamFile) -> String {
    format!("team:{}@{}", team.name, team.commit)
}

/// Changes the joined team's file under its lock.
pub(crate) fn update_file(
    state: &DaemonState,
    change: impl FnOnce(&mut TeamFile),
) -> Result<(), String> {
    let folders = folders(state);
    let _lock = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut team = read(&folders)?.ok_or("not in a team")?;
    change(&mut team);
    write(&folders, &team)
}

/// Records the user's acceptance of one proposal in the team file, if the repository still holds
/// the value that was proposed.
pub(crate) fn accept(
    state: &DaemonState,
    source: &str,
    unit: &str,
    id: &str,
    after: &serde_json::Value,
) -> Result<(), String> {
    let folders = folders(state);
    if unit == SIGNING_UNIT {
        let _lock = lock();
        let mut team = read(&folders)?.ok_or("not in a team")?;
        let offered = team
            .offered
            .take()
            .filter(|offered| serde_json::to_value(offered).ok().as_ref() == Some(after))
            .ok_or("the team's signers changed since; pull and look again")?;
        crate::team_sign::write_signers(&folders, &offered.signers)?;
        team.require_signed = offered.require_signed;
        team.signers = offered.signers;
        return write(&folders, &team);
    }
    let mut settings = files_only(state)?;
    let _lock = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let stale = || "the team's settings changed since; pull and look again".to_string();
    let mut team = read(&folders)?.ok_or_else(stale)?;
    if source_of(&team) != source {
        return Err(stale());
    }
    let copy = copy_of(&team);
    let change = apply_team(&mut settings, &copy)
        .waiting
        .into_iter()
        .find(|change| change.unit == unit && change.id == id && change.after == *after)
        .ok_or_else(stale)?;
    team.accepted.retain(|old| old.unit != unit || old.id != id);
    team.accepted.push(TeamAccepted {
        unit: unit.to_string(),
        id: id.to_string(),
        value: change.incoming.to_string(),
    });
    write(&folders, &team)
}

/// Pulls now and every [`PULL_INTERVAL`] while a team is joined. It never holds up the daemon's
/// start.
pub(crate) fn start(state: &Arc<DaemonState>) {
    let folders = folders(state);
    let state = Arc::clone(state);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(PULL_INTERVAL);
        loop {
            timer.tick().await;
            let folders = folders.clone();
            let state = Arc::clone(&state);
            let pulled = tokio::task::spawn_blocking(move || match read(&folders)? {
                Some(_) => {
                    pull(&system_git, &folders)?;
                    refresh(&state)
                }
                None => Ok(()),
            });
            if let Ok(Err(error)) = pulled.await {
                tracing::warn!("could not pull the team's settings: {error}");
            }
        }
    });
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The joined team, or none. A file that cannot be read is an error, never "not joined".
pub(crate) fn read(folders: &Folders) -> Result<Option<TeamFile>, String> {
    match std::fs::read_to_string(&folders.file) {
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|_| "the team file cannot be read; leave the team and join again".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("the team file cannot be read: {error}")),
    }
}

fn write_synced(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

pub(crate) fn write(folders: &Folders, team: &TeamFile) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("could not save the team file: {error}");
    if let Some(dir) = folders.file.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let text = toml::to_string(team).map_err(|error| error.to_string())?;
    let temporary = folders.file.with_extension("toml.tmp");
    // The copy in force is kept, to apply should the new file be damaged. With none in force
    // (a team just joined) an older team's copy must not stay behind.
    let previous = folders.file.with_file_name(TEAM_PREVIOUS_FILE);
    match std::fs::read_to_string(&folders.file) {
        Ok(current) if toml::from_str::<TeamFile>(&current).is_ok() => {
            write_synced(&temporary, &current).map_err(failed)?;
            std::fs::rename(&temporary, &previous).map_err(failed)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::remove_file(&previous);
        }
        _ => {}
    }
    // Synced before the rename, so a power cut cannot leave the file empty.
    write_synced(&temporary, &text).map_err(failed)?;
    std::fs::rename(&temporary, &folders.file).map_err(failed)
}

/// The path with its percent escapes decoded; `None` for a broken escape.
fn percent_decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let hex = [rest.next()?, rest.next()?];
        if !hex.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether what follows `file://` is plainly a path on this computer: `/path` or a drive,
/// with no server and no second leading separator, escaped or not.
fn local_file(rest: &str) -> bool {
    let Some(rest) = percent_decoded(rest) else {
        return false;
    };
    let drive = |path: &str| {
        let mut chars = path.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':')
    };
    let path = match rest.strip_prefix('/') {
        Some(path) => path,
        None if drive(&rest) => rest.as_str(),
        None => return false,
    };
    !path.starts_with(['/', '\\']) && !rest.starts_with('\\') && !rest.chars().any(char::is_control)
}

/// [`check_url`] for an address the team repository lists, which the user did not type: a
/// file URL there must also name a folder on this computer, as git reads some of them as a
/// path on another one (`file:////server/share`).
pub(crate) fn check_listed_url(url: &str) -> Result<(), String> {
    check_url(url)?;
    match url.split_once("://") {
        Some(("file", rest)) if !local_file(rest) => Err(
            "this is not a repository URL the app will use: a file URL must name a folder on \
             this computer"
                .to_string(),
        ),
        _ => Ok(()),
    }
}

/// Only `https://`, `ssh://`, `file://` and `user@host:path`, with no password in it and nothing
/// git would read as an option or as a transport helper.
pub(crate) fn check_url(url: &str) -> Result<(), String> {
    let refused = |why: &str| {
        Err(format!(
            "this is not a repository URL the app will use: {why}"
        ))
    };
    if url.starts_with('-') || url.contains("::") || url.chars().any(|c| c.is_control() || c == ' ')
    {
        return refused("it starts with '-' or holds '::', spaces or control characters");
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        return match (scheme, authority.rsplit_once('@')) {
            ("https", Some(_)) => refused("do not put a user or password in an https URL"),
            ("ssh", Some((user, _))) if user.contains(':') => refused("it holds a password"),
            ("https" | "ssh" | "file", _) => Ok(()),
            _ => refused("only https, ssh and file are allowed"),
        };
    }
    match url.split_once(':') {
        Some((host, _)) if host.contains('@') && !host.contains('/') && !host.contains('\\') => {
            Ok(())
        }
        _ => refused("only https, ssh and file are allowed"),
    }
}

/// Text from the repository, safe to show on one line.
fn shown(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// The text of the file `name` at `commit`, or none when there is none. Only a plain file of at
/// most 1 MiB inside the repository is read.
fn blob(git: Git<'_>, repo: &Path, commit: &str, name: &str) -> Result<Option<String>, String> {
    let plain = !name.is_empty()
        && !name.contains('\\')
        && !name.contains(':')
        && Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    if !plain {
        return Err(format!("{} is not a file of the repository", shown(name)));
    }
    let listed = git(repo, &["ls-tree", commit, "--", name])?;
    let listed = String::from_utf8_lossy(&listed);
    let Some(entry) = listed.lines().next() else {
        return Ok(None);
    };
    let mut fields = entry.split_whitespace();
    let (mode, kind, object) = (fields.next(), fields.next(), fields.next());
    let (Some("100644" | "100755"), Some("blob"), Some(object)) = (mode, kind, object) else {
        return Err(format!("{name} is a link or not a plain file"));
    };
    let size = git(repo, &["cat-file", "-s", object])?;
    let size: u64 = String::from_utf8_lossy(&size)
        .trim()
        .parse()
        .map_err(|_| format!("the size of {name} is unknown"))?;
    if size > MAX_FILE {
        return Err(format!("{name} is over 1 MiB"));
    }
    String::from_utf8(git(repo, &["cat-file", "blob", object])?)
        .map(Some)
        .map_err(|_| format!("{name} is not text"))
}

/// Fetches `url` and returns the validated copy of it.
fn fetch(
    git: Git<'_>,
    folders: &Folders,
    url: &str,
    old: Option<&TeamFile>,
) -> Result<TeamFile, String> {
    let repo = folders.checkout.join(REPO);
    std::fs::create_dir_all(&folders.checkout)
        .map_err(|error| format!("could not make the team folder: {error}"))?;
    // A damaged repository is made again; the good copy is in the team file, not here.
    if !repo.join("HEAD").is_file() || git(&repo, &["rev-parse", "--git-dir"]).is_err() {
        if repo.exists() {
            std::fs::remove_dir_all(&repo).map_err(|error| error.to_string())?;
        }
        git(&folders.checkout, &["init", "--bare", "--quiet", REPO])?;
    }
    git(
        &repo,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            "--",
            url,
            "HEAD",
        ],
    )?;
    let commit = git(&repo, &["rev-parse", "--verify", "FETCH_HEAD^{commit}"])?;
    let commit = String::from_utf8_lossy(&commit).trim().to_string();
    if commit.len() < 40 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("the repository gave no commit".into());
    }
    let manifest = blob(git, &repo, &commit, "team.toml")?
        .ok_or("this is not a team repository: it has no team.toml")?;
    let manifest: Manifest = toml::from_str(&manifest)
        .map_err(|_| "the repository's team.toml cannot be read".to_string())?;
    if manifest.format != 1 {
        return Err("the team repository is in a format this version does not know".into());
    }
    let signers = match &manifest.allowed_signers {
        Some(file) => blob(git, &repo, &commit, file)?
            .ok_or("the file of allowed signers is not in the repository")?,
        None => String::new(),
    };
    let asked = crate::team_sign::Signing {
        require_signed: manifest.require_signed,
        signers,
    };
    let (trusted, offered) = crate::team_sign::decide(old, asked);
    crate::team_sign::verify_new(git, folders, &repo, old, &commit, &trusted)?;
    let name = shown(manifest.name.trim());
    if name.is_empty() {
        return Err("the team has no name".into());
    }
    let mut texts = [String::new(), String::new(), String::new()];
    for (text, file) in
        texts
            .iter_mut()
            .zip(["settings.toml", "extensions.toml", "environments.toml"])
    {
        if let Some(found) = blob(git, &repo, &commit, file)? {
            toml::from_str::<toml::Table>(&found).map_err(|_| format!("{file} is not TOML"))?;
            *text = found;
        }
    }
    let [settings, extensions, environments] = texts;
    Ok(TeamFile {
        url: url.to_string(),
        name,
        commit,
        pulled_at: now(),
        failure: None,
        settings,
        extensions,
        environments,
        templates: Vec::new(),
        accepted: Vec::new(),
        ignored: Vec::new(),
        require_signed: trusted.require_signed,
        signers: trusted.signers,
        offered,
    })
}

fn status_of(team: Option<&TeamFile>, at: u64) -> TeamStatusResult {
    let Some(team) = team else {
        return TeamStatusResult::default();
    };
    let mut notices = Vec::new();
    if let Some(failure) = &team.failure {
        notices.push(format!("Using the last good copy: {failure}"));
    }
    if at.saturating_sub(team.pulled_at) > STALE_AFTER.as_secs() {
        notices.push("The team's settings are more than 30 days old.".to_string());
    }
    notices.extend(team_warnings(&team.settings));
    if team.offered.is_some() {
        notices.push("The team asks to change who may sign; accept it to trust that.".into());
    }
    TeamStatusResult {
        joined: true,
        name: Some(team.name.clone()),
        url: Some(team.url.clone()),
        commit: Some(team.commit.clone()),
        rules: team_rules(&copy_of(team))
            .into_iter()
            .map(|rule| TeamRule {
                spelling: rule.mark.spelling,
                tool: rule.mark.tool,
                pattern: rule.mark.pattern,
                action: rule.mark.action,
                ignored: rule.ignored,
                accepted: rule.accepted,
            })
            .collect(),
        notices,
    }
}

pub(crate) fn status(folders: &Folders) -> Result<TeamStatusResult, String> {
    Ok(status_of(read(folders)?.as_ref(), now()))
}

pub(crate) fn join(git: Git<'_>, folders: &Folders, url: &str) -> Result<TeamStatusResult, String> {
    check_url(url)?;
    let _lock = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    if read(folders)?.is_some() {
        return Err("already in a team: leave it first".into());
    }
    let team = fetch(git, folders, url, None).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&folders.checkout);
    })?;
    write(folders, &team)?;
    Ok(status_of(Some(&team), now()))
}

/// Fetches again. Any failure keeps the last good copy and says why.
pub(crate) fn pull(git: Git<'_>, folders: &Folders) -> Result<TeamStatusResult, String> {
    let _lock = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(mut team) = read(folders)? else {
        return Err("not in a team".into());
    };
    check_url(&team.url)?;
    match fetch(git, folders, &team.url, Some(&team)) {
        Ok(fetched) => {
            team = TeamFile {
                accepted: std::mem::take(&mut team.accepted),
                templates: std::mem::take(&mut team.templates),
                ignored: std::mem::take(&mut team.ignored),
                ..fetched
            };
            // A rule that changed or went away is a new rule: its mark goes.
            let held = team_rules(&copy_of(&team));
            team.ignored
                .retain(|mark| held.iter().any(|rule| rule.mark == *mark));
        }
        Err(error) => team.failure = Some(error),
    }
    write(folders, &team)?;
    Ok(status_of(Some(&team), now()))
}

pub(crate) fn leave(folders: &Folders) -> Result<(), String> {
    let _lock = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let gone = |removed: std::io::Result<()>| match removed {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("could not leave the team: {error}"))
        }
        _ => Ok(()),
    };
    gone(std::fs::remove_file(&folders.file))?;
    gone(std::fs::remove_file(
        folders.file.with_file_name(TEAM_PREVIOUS_FILE),
    ))?;
    gone(std::fs::remove_file(&folders.signers))?;
    gone(std::fs::remove_dir_all(&folders.checkout))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const COMMIT: &str = "0123456789012345678901234567890123456789";
    const URL: &str = "https://example.test/team.git";

    /// A repository of `(name, mode, content)` files that records what git was asked.
    fn double<'a>(
        files: &'a [(&'a str, &'a str, String)],
        calls: &'a RefCell<Vec<String>>,
    ) -> impl Fn(&Path, &[&str]) -> Result<Vec<u8>, String> + 'a {
        move |_, args| {
            calls.borrow_mut().push(args.join(" "));
            let object = |id: &str| files[id.parse::<usize>().unwrap()].2.clone();
            Ok(match args {
                ["rev-parse", "--verify", _] => COMMIT.into(),
                ["ls-tree", _, _, name] => files
                    .iter()
                    .position(|file| file.0 == *name)
                    .map(|at| format!("{} blob {at}\t{name}\n", files[at].1))
                    .unwrap_or_default()
                    .into_bytes(),
                ["cat-file", "-s", id] => object(id).len().to_string().into_bytes(),
                ["cat-file", "blob", id] => object(id).into_bytes(),
                _ => Vec::new(),
            })
        }
    }

    fn folders(home: &Path) -> Folders {
        Folders::new(&home.join("config"), &home.join("data"))
    }

    fn manifest() -> (&'static str, &'static str, String) {
        ("team.toml", "100644", "format = 1\nname = \"ops\"\n".into())
    }

    #[test]
    fn an_ignore_mark_goes_when_the_rule_changes_and_leave_drops_every_rule() {
        let home = tempfile::tempdir().unwrap();
        let folders = folders(home.path());
        let calls = RefCell::default();
        let file = |action: &str| {
            format!("[[permissions.rules]]\ntool = \"write_file\"\naction = \"{action}\"\n")
        };
        let files = [manifest(), ("settings.toml", "100644", file("deny"))];
        join(&double(&files, &calls), &folders, URL).unwrap();
        let params = TeamIgnoreParams {
            spelling: "rules".into(),
            tool: "write_file".into(),
            pattern: String::new(),
            action: "deny".into(),
            ignored: true,
        };
        set_ignored(&folders, params.clone()).unwrap();
        assert!(status(&folders).unwrap().rules[0].ignored);
        let changed = [manifest(), ("settings.toml", "100644", file("ask"))];
        pull(&double(&changed, &calls), &folders).unwrap();
        assert!(read(&folders).unwrap().unwrap().ignored.is_empty());
        assert!(set_ignored(&folders, params).is_err());
        leave(&folders).unwrap();
        assert!(status(&folders).unwrap().rules.is_empty());
    }

    #[test]
    fn only_https_ssh_and_file_urls_pass() {
        for good in [
            URL,
            "ssh://git@host/x",
            "git@host:x/y.git",
            "file:///srv/team",
        ] {
            assert!(check_url(good).is_ok(), "{good}");
        }
        for bad in [
            "-oProxyCommand=x",
            "ext::sh -c id",
            "ext::sh",
            "http://host/x",
            "git://host/x",
            "https://user:secret@host/x",
            "../folder",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_listed_file_url_stays_on_this_computer_and_the_users_own_is_free() {
        for url in ["file:///C:/a%20b/team.git", "file:///srv/a%20b"] {
            assert!(check_url(url).is_ok(), "{url}");
            assert!(check_listed_url(url).is_ok(), "{url}");
        }
        for url in [
            "file:////server/share/x.git",
            "file:///%2Fserver/share",
            "file:///%5C%5Cserver/x",
            "file://server/share",
        ] {
            assert!(check_listed_url(url).is_err(), "{url}");
        }
        assert!(check_url("file:////server/share/team.git").is_ok());
    }

    #[test]
    fn a_join_checks_nothing_out_and_contacts_only_the_url_given() {
        let home = tempfile::tempdir().unwrap();
        let calls = RefCell::default();
        let files = [manifest()];
        let status = join(&double(&files, &calls), &folders(home.path()), URL).unwrap();
        assert_eq!(status.name.as_deref(), Some("ops"));
        for call in calls.borrow().iter() {
            assert!(!call.starts_with("checkout") && !call.starts_with("submodule"));
            assert!(!call.contains("://") || call.contains(URL), "{call}");
        }
    }

    #[test]
    fn a_link_an_outside_path_or_a_large_file_keeps_the_last_good_copy() {
        let home = tempfile::tempdir().unwrap();
        let calls = RefCell::default();
        let folders = folders(home.path());
        join(&double(&[manifest()], &calls), &folders, URL).unwrap();
        let outside = (
            "team.toml",
            "100644",
            "format = 1\nname = \"x\"\nallowed_signers = \"../keys\"\n".to_string(),
        );
        for bad in [
            vec![
                manifest(),
                ("settings.toml", "120000", "/etc/passwd".into()),
            ],
            vec![
                manifest(),
                ("settings.toml", "100644", "#".repeat(1024 * 1024 + 1)),
            ],
            vec![outside],
        ] {
            let status = pull(&double(&bad, &calls), &folders).unwrap();
            assert_eq!(status.name.as_deref(), Some("ops"));
            assert!(status.notices[0].starts_with("Using the last good copy"));
        }
    }

    #[test]
    fn an_unreachable_remote_or_no_git_keeps_or_refuses() {
        let home = tempfile::tempdir().unwrap();
        let calls = RefCell::default();
        let folders = folders(home.path());
        let down = |_: &Path, _: &[&str]| Err("a team needs git".to_string());
        assert!(join(&down, &folders, URL).unwrap_err().contains("git"));
        join(&double(&[manifest()], &calls), &folders, URL).unwrap();
        let status = pull(&down, &folders).unwrap();
        assert_eq!(status.commit.as_deref(), Some(COMMIT));
        leave(&folders).unwrap();
        assert!(!status_of(read(&folders).unwrap().as_ref(), 0).joined);
    }

    const USER: &str = "[[budgets.limits]]\nid = \"day\"\nwindow = \"daily\"\ntokens = 1000\n";

    fn daemon(home: &Path) -> (Arc<DaemonState>, PathBuf) {
        let paths = imperium_config::Paths::under(home);
        let file = paths.user_config_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, USER).unwrap();
        let settings = imperium_config::load(&paths, None, std::iter::empty())
            .unwrap()
            .settings()
            .unwrap();
        (DaemonState::new(paths, settings, None), file)
    }

    fn repository(tokens: u32) -> [(&'static str, &'static str, String); 2] {
        let budget =
            format!("[[budgets.limits]]\nid = \"day\"\nwindow = \"daily\"\ntokens = {tokens}\n");
        [manifest(), ("settings.toml", "100644", budget)]
    }

    fn tokens(state: &DaemonState) -> Option<u64> {
        state.budgets().settings().limits[0].tokens
    }

    /// Join, pull and leave: a lowered budget applies, a raised one waits and can be accepted,
    /// dropping the key or leaving takes the effect away, and the user's file never changes.
    #[test]
    fn the_team_layer_narrows_proposes_and_goes_away_again() {
        let home = tempfile::tempdir().unwrap();
        let (state, user) = daemon(home.path());
        let folders = super::folders(&state);
        let calls = RefCell::default();

        join(&double(&repository(10), &calls), &folders, URL).unwrap();
        refresh(&state).unwrap();
        assert_eq!(tokens(&state), Some(10));

        pull(&double(&repository(5000), &calls), &folders).unwrap();
        refresh(&state).unwrap();
        assert_eq!(tokens(&state), Some(1000));
        let waiting = crate::sync::proposals(&state).unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].source, format!("team:ops@{COMMIT}"));
        crate::sync::accept(&state, &waiting[0].id).unwrap();
        assert_eq!(tokens(&state), Some(5000));

        pull(&double(&[manifest()], &calls), &folders).unwrap();
        refresh(&state).unwrap();
        assert_eq!(tokens(&state), Some(1000));

        pull(&double(&repository(10), &calls), &folders).unwrap();
        refresh(&state).unwrap();
        leave(&folders).unwrap();
        refresh(&state).unwrap();
        assert_eq!(tokens(&state), Some(1000));
        assert_eq!(std::fs::read_to_string(user).unwrap(), USER);
        for call in calls.borrow().iter() {
            assert!(!call.contains("://") || call.contains(URL), "{call}");
        }
    }

    /// A reload keeps what a team budget has already alerted, so the alert is not sent again.
    #[test]
    fn a_reload_keeps_a_team_budgets_sent_alerts() {
        let home = tempfile::tempdir().unwrap();
        let (state, _) = daemon(home.path());
        let folders = super::folders(&state);
        let calls = RefCell::default();
        let budget = "[[budgets.limits]]\nid = \"team\"\nwindow = \"daily\"\ntokens = 10\n";
        let files = [manifest(), ("settings.toml", "100644", budget.to_string())];
        join(&double(&files, &calls), &folders, URL).unwrap();
        refresh(&state).unwrap();
        let today = chrono::Utc::now().date_naive();
        let spent = crate::budgets::CallUsage {
            environment_id: None,
            source: None,
            spec: "a:m".into(),
            agent_id: None,
            unattended: false,
            tokens: 100,
            cost_usd: None,
            currency: None,
        };
        assert!(!state.budgets().record(today, &spent).is_empty());
        let alerted = || {
            state
                .budgets()
                .standings(today)
                .into_iter()
                .find(|standing| standing.budget.id == "team")
                .unwrap()
                .alerted
        };
        let sent = alerted();
        assert!(!sent.is_empty());
        crate::sync::reload(&state).unwrap();
        assert_eq!(alerted(), sent);
    }

    /// A template waits as a proposal, is bound only after acceptance and with every slot
    /// filled, and a changed image is proposed again.
    #[tokio::test]
    async fn a_template_becomes_an_environment_only_after_yes_and_binding() {
        let home = tempfile::tempdir().unwrap();
        let (state, _) = daemon(home.path());
        let folders = super::folders(&state);
        let calls = RefCell::default();
        let repository = |image: &str| {
            let text = format!(
                "[[template]]\nname = \"web\"\nslots = [\"code\"]\n\
                 runtime = {{ kind = \"docker\", image = \"{image}\" }}\n"
            );
            [manifest(), ("environments.toml", "100644", text)]
        };
        let code = home.path().join("code");
        std::fs::create_dir_all(&code).unwrap();
        let given =
            std::collections::BTreeMap::from([("code".to_string(), code.display().to_string())]);

        join(&double(&repository("rust:1"), &calls), &folders, URL).unwrap();
        refresh(&state).unwrap();
        assert!(crate::team_content::bind(&state, "web", &given).is_err());
        let waiting = crate::sync::proposals(&state).unwrap();
        crate::team_content::accept(&state, &waiting[0].id)
            .await
            .unwrap();
        assert!(crate::team_content::bind(&state, "web", &Default::default()).is_err());
        let id = crate::team_content::bind(&state, "web", &given).unwrap();
        assert!(state.environments().get(&id).is_some());

        pull(&double(&repository("rust:2"), &calls), &folders).unwrap();
        refresh(&state).unwrap();
        let waiting = crate::sync::proposals(&state).unwrap();
        assert!(waiting.iter().any(|proposal| {
            proposal.entry_id == "web"
                && proposal.state == imperium_protocol::methods::ProposalState::Pending
        }));
    }

    #[test]
    fn saving_the_shown_budgets_leaves_the_team_rows_out_of_the_users_file() {
        let home = tempfile::tempdir().unwrap();
        let (state, user) = daemon(home.path());
        let folders = super::folders(&state);
        let calls = RefCell::default();
        join(&double(&repository(10), &calls), &folders, URL).unwrap();
        refresh(&state).unwrap();

        let shown = crate::budgets::get(&state).unwrap().settings;
        crate::budgets::set(&state, shown).unwrap();
        let written = std::fs::read_to_string(&user).unwrap();
        assert!(written.contains("1000"), "{written}");
        leave(&folders).unwrap();
        refresh(&state).unwrap();
        assert_eq!(tokens(&state), Some(1000));
    }
}
