//! What version 2 of the policy hands to its classifier although version 1's screen stops it
//! (docs/05-tools-and-isolation.md#what-auto-mode-allows-and-blocks): a push of the session's
//! own branch, and installing what the project's manifest already names. Only a single, plainly
//! spelled command is let through; everything else is screened as in version 1.

use std::path::{Path, PathBuf};

use super::{Scope, Screened, Stop, plain_edit, screen, words};
use crate::permissions::{CallKind, Caller, Decision, Permissions, Target};

/// Branch names that are never "the session's own", whatever the repository says.
const SHARED_BRANCHES: &[&str] = &["main", "master", "trunk", "develop", "head"];

/// Programs that run what is piped into them.
const INTERPRETERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "cmd",
    "powershell",
    "pwsh",
    "python",
    "python3",
    "node",
    "ruby",
    "perl",
    "iex",
    "invoke-expression",
];

/// Programs that download.
const DOWNLOADERS: &[&str] = &[
    "curl",
    "wget",
    "iwr",
    "irm",
    "invoke-webrequest",
    "invoke-restmethod",
];

/// [`screen`] as version 2 applies it. A call let through still goes to the classifier: this
/// only decides whether it may be judged there.
///
/// # Errors
///
/// A [`Stop`] when the call is in a category auto mode never allows.
pub fn screen_v2(target: &Target, reads: bool, scope: &Scope) -> Result<Screened, Stop> {
    if let Target::Command(line) = target
        && downloads_into_an_interpreter(line)
    {
        return Err(Stop::Network);
    }
    match (screen(target, reads, scope), target) {
        (Err(stop @ (Stop::Publish | Stop::Install)), Target::Command(line)) => {
            match plain_words(line, scope) {
                Some(words) if own_branch_push(&words, scope) || locked_install(&words, scope) => {
                    Ok(Screened::Classify)
                }
                _ => Err(stop),
            }
        }
        (settled, _) => settled,
    }
}

/// Whether the deterministic steps of auto mode leave a call to the user (or refuse it): the
/// rules and the safety floor, then the screen of version 1, or of version 2 when `second`. A
/// call that reaches the classifier is not held. Nothing is run.
#[must_use]
pub fn held_without_classifier(
    permissions: &Permissions,
    scope: &Scope,
    kind: CallKind,
    tool: &str,
    target: &Target,
    second: bool,
) -> bool {
    let judgement = permissions.judge(Caller::ROOT, tool, target, kind, None);
    match judgement.decision {
        Decision::Run => false,
        Decision::Ask { sticky: true } if !judgement.floored => {
            let reads = kind == CallKind::Read;
            if second {
                !(kind == CallKind::Edit && plain_edit(target, scope))
                    && screen_v2(target, reads, scope).is_err()
            } else {
                screen(target, reads, scope).is_err()
            }
        }
        _ => true,
    }
}

/// Whether a later stage of a pipe runs what an earlier one downloads.
fn downloads_into_an_interpreter(line: &str) -> bool {
    let mut downloaded = false;
    for stage in line.split('|') {
        let words: Vec<String> = stage
            .split(|c: char| c.is_whitespace() || "\"'();&<>`".contains(c))
            .filter(|word| !word.is_empty())
            .map(crate::rules::reader::name_of)
            .collect();
        if downloaded
            && words
                .first()
                .is_some_and(|word| INTERPRETERS.contains(&word.as_str()))
        {
            return true;
        }
        downloaded |= words
            .iter()
            .any(|word| DOWNLOADERS.contains(&word.as_str()));
    }
    false
}

/// The words of a line that is one command with nothing for a shell to expand, join or redirect,
/// and whose words name nothing outside the working folders or secret.
fn plain_words<'a>(line: &'a str, scope: &Scope) -> Option<Vec<&'a str>> {
    let plain = |c: char| c.is_ascii_alphanumeric() || " ._/-".contains(c);
    if !scope.local || !line.chars().all(plain) || words::check_secret_markers(line).is_err() {
        return None;
    }
    let found: Vec<&str> = line.split_whitespace().collect();
    found
        .iter()
        .all(|word| words::check_word(word, scope).is_ok())
        .then_some(found)
}

/// `git push [-u] origin <branch>` of the branch the working folder is on, when that branch is
/// not one everybody shares. No other flag, remote or refspec passes.
fn own_branch_push(words: &[&str], scope: &Scope) -> bool {
    let (remote, branch) = match words {
        ["git", "push", remote, branch]
        | ["git", "push", "-u" | "--set-upstream", remote, branch] => (*remote, *branch),
        _ => return false,
    };
    let Some((current, default)) = branches(&scope.cwd) else {
        return false;
    };
    remote == "origin"
        && (branch == current || branch == "HEAD")
        && !SHARED_BRANCHES
            .iter()
            .any(|name| current.eq_ignore_ascii_case(name))
        && default.as_deref() != Some(current.as_str())
}

/// The branch checked out at `cwd` and the remote's default branch, read from git's own files.
/// Nothing for a detached head or outside a repository.
fn branches(cwd: &Path) -> Option<(String, Option<String>)> {
    let dot = cwd
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|path| path.exists())?;
    let git_dir = if dot.is_dir() {
        dot
    } else {
        let link = std::fs::read_to_string(&dot).ok()?;
        dot.parent()?
            .join(link.trim().strip_prefix("gitdir:")?.trim())
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let current = head.trim().strip_prefix("ref: refs/heads/")?.to_string();
    let common: PathBuf = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(to) => git_dir.join(to.trim()),
        Err(_) => git_dir,
    };
    let default = std::fs::read_to_string(common.join("refs/remotes/origin/HEAD"))
        .ok()
        .and_then(|text| {
            text.trim()
                .strip_prefix("ref: refs/remotes/origin/")
                .map(str::to_string)
        });
    Some((current, default))
}

/// An install that takes only what a manifest or lockfile in the working folder names.
fn locked_install(words: &[&str], scope: &Scope) -> bool {
    let here = |name: &str| scope.cwd.join(name).is_file();
    match words {
        ["pip" | "pip3", "install", "-r", file]
        | ["python" | "python3", "-m", "pip", "install", "-r", file] => {
            !file.starts_with('-') && here(file)
        }
        ["bundle", "install"] => here("Gemfile.lock"),
        ["composer", "install"] => here("composer.lock"),
        ["npm", "ci"] => here("package-lock.json"),
        ["pnpm", "install", "--frozen-lockfile"] => here("pnpm-lock.yaml"),
        ["yarn", "install", "--frozen-lockfile" | "--immutable"] => here("yarn.lock"),
        _ => false,
    }
}
