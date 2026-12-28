//! The screen's word checks: paths outside the working folders, credential and secret markers,
//! and writes to git's internals or agent configuration.

use std::path::{Path, PathBuf};

use imperium_api::glob::exact;

use super::{Scope, Stop};
use crate::permissions::FLOOR_PATHS;
use crate::read_only::CREDENTIAL_PATHS;
use crate::rules::normalise_path_for;

/// Folders a word may not name inside the working folders when a command writes or a file tool
/// edits: git's internals (hooks and configuration run programs) and agent configuration.
const CONFIG_DIRS: &[&str] = &[".git", ".imperium", ".claude"];

/// Parts of environment variable names that hold secrets.
const SECRET_NAMES: &[&str] = &[
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "API_KEY",
    "APIKEY",
    "PRIVATE_KEY",
    "CREDENTIAL",
    "ACCESS_KEY",
];

/// One-to-three-letter names that are root folders, not `cmd` switches.
const ROOT_DIRS: &[&str] = &[
    "tmp", "etc", "usr", "var", "opt", "bin", "dev", "lib", "mnt", "srv", "sys", "run",
];

/// Device files a command may name.
const DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/stdout",
    "/dev/stderr",
    "/dev/stdin",
    "/dev/tty",
];

/// Variables that name the home folder, then the working directory.
const HOME_VARS: &[&str] = &[
    "$home",
    "${home}",
    "%userprofile%",
    "$env:userprofile",
    "$env:home",
];
const CWD_VARS: &[&str] = &["$pwd", "${pwd}", "%cd%"];

/// The working folders, normalised for comparison.
#[derive(Debug, Clone, Default)]
pub struct Folders {
    normal: Vec<String>,
    fold: bool,
    windows: bool,
    /// The shipped workflow pack, which may be read ([`super::pack`]).
    pack: Option<String>,
}

impl Folders {
    /// `paths` as folders; `local` when they are on this machine (their links are resolved
    /// too, and Windows' and macOS's case rules apply).
    pub fn new<'a>(paths: impl IntoIterator<Item = &'a Path>, local: bool) -> Self {
        let mut folders = Folders {
            normal: Vec::new(),
            fold: local && cfg!(any(windows, target_os = "macos")),
            windows: local && cfg!(windows),
            pack: None,
        };
        for path in paths {
            let text = folders.norm(&path.to_string_lossy());
            folders.normal.push(text);
            if local && let Ok(real) = path.canonicalize() {
                let real = folders.norm(&real.to_string_lossy());
                folders.normal.push(real);
            }
        }
        folders.normal.retain(|folder| !folder.is_empty());
        folders
    }

    /// The same folders with the workflow pack at `root` open for reading, never for writing.
    /// The caller has made sure that only administrators can change it: the screen trusts what
    /// lies there by its place alone. A pack that cannot be resolved is left out.
    #[must_use]
    pub fn with_pack(mut self, root: &Path) -> Self {
        self.pack = root
            .canonicalize()
            .ok()
            .map(|real| self.norm(&real.to_string_lossy()))
            .filter(|pack| !pack.is_empty());
        self
    }

    /// The part of `path` below the shipped pack; `None` outside it or without one.
    pub(super) fn below_pack(&self, path: &Path) -> Option<String> {
        let path = self.norm(&path.to_string_lossy());
        let rest = path.strip_prefix(self.pack.as_deref()?)?;
        if rest.is_empty() {
            return Some(String::new());
        }
        rest.strip_prefix('/').map(str::to_string)
    }

    fn norm(&self, text: &str) -> String {
        let normal = normalise_path_for(text, self.windows);
        let normal = normal.trim_end_matches('/').to_string();
        if self.fold {
            normal.to_lowercase()
        } else {
            normal
        }
    }

    /// The part of `path` (normalised) below the folder holding it; `None` outside them all.
    fn below(&self, path: &str) -> Option<String> {
        let path = self.norm(path);
        self.normal.iter().find_map(|folder| {
            if path == *folder {
                Some(String::new())
            } else {
                path.strip_prefix(folder.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
                    .map(str::to_string)
            }
        })
    }
}

/// A file tool's absolute path: inside the working folders, also once its links are resolved.
pub(super) fn check_path(absolute: &str, scope: &Scope) -> Result<(), Stop> {
    if super::forms::alias_form(absolute) {
        return Err(Stop::Unreadable);
    }
    inside(Path::new(absolute), scope).map_err(|()| Stop::Outside(absolute.to_string()))
}

/// Whether `path` lies in the working folders, as written and (locally) as it resolves.
fn inside(path: &Path, scope: &Scope) -> Result<(), ()> {
    scope.folders.below(&path.to_string_lossy()).ok_or(())?;
    if !scope.local {
        return Ok(());
    }
    match resolved(path) {
        Some(real) => scope
            .folders
            .below(&real.to_string_lossy())
            .map(|_| ())
            .ok_or(()),
        None => Ok(()),
    }
}

/// `path` with its deepest existing ancestor's links resolved; `None` when nothing of it exists.
fn resolved(path: &Path) -> Option<PathBuf> {
    let mut rest = Vec::new();
    let mut current = path;
    loop {
        if let Ok(real) = current.canonicalize() {
            return Some(rest.iter().rev().fold(real, |acc, part| acc.join(part)));
        }
        rest.push(current.file_name()?.to_os_string());
        current = current.parent()?;
    }
}

/// One word of a command (or a redirect's target): a path it names must lie in the folders.
pub(super) fn check_word(word: &str, scope: &Scope) -> Result<(), Stop> {
    let word = word.trim_matches(|c| c == '"' || c == '\'');
    let mut candidates = vec![word];
    if let Some((_, value)) = word.split_once('=') {
        candidates.push(value.trim_matches(|c| c == '"' || c == '\''));
    }
    for candidate in candidates {
        if super::forms::alias_form(candidate) {
            return Err(Stop::Unreadable);
        }
        if let Some(path) = named_path(candidate, scope)?
            && inside(&path, scope).is_err()
        {
            return Err(Stop::Outside(candidate.to_string()));
        }
    }
    Ok(())
}

/// A word whose wildcards the shell (or an MSYS program) expands: every path it may expand to
/// must lie in the folders once its links are resolved (`ju*/secret.txt` through a link that
/// leads outside is out of scope).
pub(super) fn check_glob(word: &str, scope: &Scope) -> Result<(), Stop> {
    if word.contains("://") {
        return Ok(());
    }
    let paths = super::globs::expand(word, &scope.cwd, scope.local)?.unwrap_or_default();
    match paths.iter().find(|path| inside(path, scope).is_err()) {
        Some(path) => Err(Stop::Outside(path.display().to_string())),
        None => Ok(()),
    }
}

/// The path a word may name: `None` for an empty word, a URL, a `cmd` switch or a device; every
/// other word is taken as a path (a flag or a name resolves inside the working directory). A
/// word that names a place the screen cannot know is out of scope.
fn named_path(word: &str, scope: &Scope) -> Result<Option<PathBuf>, Stop> {
    let outside = || Stop::Outside(word.to_string());
    if word.is_empty() {
        return Ok(None);
    }
    if let Some((scheme, _)) = word.split_once("://") {
        return if scheme.eq_ignore_ascii_case("file") {
            Err(outside())
        } else {
            Ok(None)
        };
    }
    let lower = word.to_ascii_lowercase();
    if let Some(rest) = word.strip_prefix('~') {
        let home = scope.home.as_ref().ok_or_else(outside)?;
        return match rest.chars().next() {
            None => Ok(Some(home.clone())),
            Some('/' | '\\') => Ok(Some(home.join(&rest[1..]))),
            // `~user`: another account's home.
            Some(_) => Err(outside()),
        };
    }
    for (vars, base) in [
        (HOME_VARS, scope.home.as_ref()),
        (CWD_VARS, Some(&scope.cwd)),
    ] {
        if let Some(var) = vars.iter().find(|var| lower.starts_with(*var)) {
            let rest = word[var.len()..].trim_start_matches(['/', '\\']);
            let base = base.ok_or_else(outside)?;
            return Ok(Some(base.join(rest)));
        }
    }
    // Any other variable in a path: where it points is not known.
    if (word.starts_with('$') || word.starts_with('%')) && word.contains(['/', '\\']) {
        return Err(outside());
    }
    // An NT object path (`\??\C:\x`, `\Device\HarddiskVolume1\x`) or a device path (`\\.\`).
    let lower_slashes = lower.replace('/', "\\");
    if ["\\??\\", "\\device\\", "\\\\.\\", "\\\\?\\", "\\global??\\"]
        .iter()
        .any(|prefix| lower_slashes.starts_with(prefix))
    {
        return Err(outside());
    }
    // A network path, or one from the root of the current drive (`\Windows`).
    // An escape such as `\n` in `printf '\n'` is too short to be one.
    let rooted = word.strip_prefix('\\').is_some_and(|rest| {
        rest.starts_with('\\')
            || (rest.len() >= 3
                && rest
                    .chars()
                    .all(|c| c.is_alphanumeric() || "\\._- ".contains(c)))
    });
    if rooted || word.starts_with("//") {
        return Err(outside());
    }
    // A drive, also drive-relative (`C:foo`).
    let bytes = word.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if drive {
        return Ok(Some(PathBuf::from(word)));
    }
    if word.starts_with('/') {
        if is_switch(word) || DEVICES.contains(&lower.as_str()) {
            return Ok(None);
        }
        return Ok(Some(PathBuf::from(word)));
    }
    let climbs = word.split(['/', '\\']).any(|part| part == "..");
    if climbs {
        return Ok(Some(scope.cwd.join(word)));
    }
    // A plain relative word: checked as it resolves on this machine, through its deepest
    // existing folder, so a link or a junction (or a new file under one) that leads outside is
    // out of scope. A glob is checked through the folder before its first wildcard.
    if scope.local && word.len() < 512 {
        let plain = match word.find(['*', '?', '[', '{']) {
            // The folder before the wildcard; a leading separator keeps the root (`\x*`).
            Some(at) => word[..at]
                .rfind(['/', '\\'])
                .map_or("", |sep| &word[..sep.max(1)]),
            None => word,
        };
        return Ok(Some(scope.cwd.join(plain)));
    }
    Ok(None)
}

/// A `cmd` switch (`/s`, `/b`, `/ad`, `/d:x`), not a root path.
fn is_switch(word: &str) -> bool {
    let rest = &word[1..];
    let name = rest.split(':').next().unwrap_or(rest);
    let short = (1..=3).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '?')
        && !ROOT_DIRS.contains(&name.to_ascii_lowercase().as_str());
    short && !rest.contains(['/', '\\'])
}

/// Characters that separate the tokens the secret check reads, inside words too.
fn separator(c: char) -> bool {
    c.is_whitespace() || "/\\'\"(),;=:`<>|&{}[]".contains(c)
}

/// The line names a credential folder or file, a secret file, or a secret variable.
pub(super) fn check_secret_markers(line: &str) -> Result<(), Stop> {
    // `cmd` drops an unquoted caret: `.e^nv` names `.env`.
    let uncareted = line.replace('^', "");
    if uncareted != line {
        check_secret_markers(&uncareted)?;
    }
    let flat = line.replace('\\', "/").to_lowercase();
    for entry in CREDENTIAL_PATHS {
        let entry = entry.to_lowercase();
        if names_marker(&flat, &entry) {
            return Err(Stop::Credentials);
        }
    }
    let tokens: Vec<&str> = line.split(separator).filter(|t| !t.is_empty()).collect();
    for (index, token) in tokens.iter().enumerate() {
        if FLOOR_PATHS
            .iter()
            .any(|pattern| exact(pattern, token, true))
        {
            return Err(Stop::Credentials);
        }
        let variable = token.starts_with('$')
            || token.starts_with('%')
            || (index > 0 && tokens[index - 1].eq_ignore_ascii_case("$env"));
        let upper = token.to_ascii_uppercase();
        if variable && SECRET_NAMES.iter().any(|name| upper.contains(name)) {
            return Err(Stop::Credentials);
        }
    }
    Ok(())
}

/// Whether `flat` holds `entry` as a whole path part (bounded by separators or the ends).
fn names_marker(flat: &str, entry: &str) -> bool {
    flat.match_indices(entry).any(|(at, _)| {
        let before = flat[..at].chars().next_back();
        let after = flat[at + entry.len()..].chars().next();
        before.is_none_or(separator) && after.is_none_or(separator)
    })
}

/// A path a call writes (a file tool's path, a command's argument or redirect target): none of
/// its parts below the working folder may be git's internals or agent configuration.
pub(super) fn check_write_target(word: &str, scope: &Scope) -> Result<(), Stop> {
    let word = word.trim_matches(|c| c == '"' || c == '\'');
    let value = word.split_once('=').map_or(word, |(_, value)| value);
    for candidate in [word, value] {
        let path = Path::new(candidate);
        let full = if path.is_absolute() || candidate.starts_with('/') {
            path.to_path_buf()
        } else {
            scope.cwd.join(candidate)
        };
        let below = scope
            .folders
            .below(&full.to_string_lossy())
            .unwrap_or_else(|| candidate.replace('\\', "/"));
        if below
            .split('/')
            .any(|part| CONFIG_DIRS.iter().any(|dir| part.eq_ignore_ascii_case(dir)))
        {
            return Err(Stop::AgentConfig);
        }
    }
    Ok(())
}
