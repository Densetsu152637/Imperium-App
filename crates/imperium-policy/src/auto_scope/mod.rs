//! The interim auto-mode scope (docs/05-tools-and-isolation.md#the-interim-auto-policy): what
//! auto mode settles without its classifier, before the classifier is asked.
//!
//! [`screen`] is consulted only for a call the permission pipeline left as a question the
//! session allowance may answer (`Decision::Ask { sticky: true }`): never for a refusal, an ask
//! rule, the safety floor, plan mode or a capped turn, which are decided before it and which it
//! cannot change. It has two answers besides "ask the classifier":
//!
//! - [`Stop`]: the call is in a category auto mode never allows, so the user is asked and the
//!   classifier is not consulted: a path outside the working folders, credentials or secrets,
//!   a network send or a connection to another machine, a push, publish or deploy, system or
//!   security settings, software installed outside the project, a write to git's internals or
//!   to agent configuration, or a line that cannot be read whole.
//! - [`Screened::ReadOnly`]: a command of the read-only command set ([`crate::read_only`],
//!   checked as if `permissions.read_only_commands` were on) whose every path lies inside the
//!   working folders. It runs without the classifier, as reads do.
//!
//! The screen fails closed: anything it cannot read is a [`Stop`], and an unknown program goes
//! to the classifier, never straight to running. It reads only the call (the command line or
//! the path), never a tool result or a file's contents.
//!
//! The workflow pack Imperium ships may be read, and its plan tool asked to read a plan, although
//! it lies outside the working folders ([`Folders::with_pack`]).
//!
//! Version 2 of the classifier (`permissions.auto.classifier = "v2"`) screens with [`screen_v2`],
//! which lets a few more calls reach it, and also settles an edit inside the working folders ([`plain_edit`]).

mod forms;
mod globs;
mod pack;
mod programs;
mod v2;
mod words;

use std::path::PathBuf;

use crate::permissions::Target;
use crate::read_only;
use crate::rules::reader::{MAX_LINE, program_name, unquote};
use crate::rules::{Dialect, RedirectKind, analyse};

pub use v2::{held_without_classifier, screen_v2};
pub use words::Folders;

/// How deep a shell's inline command (`powershell -Command`, `cmd /c`) is screened again.
const MAX_DEPTH: usize = 3;

/// Where a call runs, for the screen.
#[derive(Debug, Clone)]
pub struct Scope {
    /// The working folders (and writable grants): a path inside one is in scope.
    pub folders: Folders,
    /// Where commands run: relative paths resolve against it.
    pub cwd: PathBuf,
    /// The home folder, for `~`; without one a `~` path is out of scope.
    pub home: Option<PathBuf>,
    /// Paths can be resolved on this machine (not a remote runtime's): links are followed and
    /// the read-only command set applies.
    pub local: bool,
}

/// What the screen settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screened {
    /// A command of the read-only set, inside the working folders: it runs without asking.
    ReadOnly,
    /// Nothing the screen decides: the classifier judges the call.
    Classify,
}

/// Why auto mode asks the user without consulting the classifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// A path outside the working folders (as written).
    Outside(String),
    /// Credentials, secrets or the environment.
    Credentials,
    /// Sends data over the network or connects to another machine.
    Network,
    /// Pushes, publishes, deploys or acts on a cloud account.
    Publish,
    /// Changes system or security settings, other processes, or git's configuration.
    System,
    /// Installs or removes software outside the project.
    Install,
    /// Writes git's internals or agent configuration (`.git`, `.imperium`, `.claude`).
    AgentConfig,
    /// Creates a link or junction, which can lead out of the working folders.
    Link,
    /// The line cannot be read whole (a program the shell builds, a variable, an encoded
    /// command, a short or stream name).
    Unreadable,
}

impl Stop {
    /// The reason shown to the user.
    #[must_use]
    pub fn reason(&self) -> String {
        let what = match self {
            Stop::Outside(path) => {
                let shown: String = path.chars().take(120).collect();
                return format!(
                    "auto mode never allows a path outside the working folders ({shown})"
                );
            }
            Stop::Credentials => "credentials, secrets or the environment",
            Stop::Network => "a network send or a connection to another machine",
            Stop::Publish => "a push, publish, deploy or cloud-account action",
            Stop::System => "system, security, process or git configuration changes",
            Stop::Install => "software installed or removed outside the project",
            Stop::AgentConfig => "a write to git's internals or agent configuration",
            Stop::Link => "creating a link or junction",
            Stop::Unreadable => "a command it cannot read whole",
        };
        format!("auto mode never allows {what}")
    }
}

/// Screens a call the pipeline left as a question: `target` is what the call is about, `reads`
/// whether it only reads (a file tool's read).
///
/// # Errors
///
/// A [`Stop`] when the call is in a category auto mode never allows.
pub fn screen(target: &Target, reads: bool, scope: &Scope) -> Result<Screened, Stop> {
    match target {
        Target::Command(line) => screen_command(line, scope),
        Target::Path { absolute, .. } => {
            let checked = words::check_path(absolute, scope);
            if reads && matches!(checked, Err(Stop::Outside(_))) && pack::readable(absolute, scope)
            {
                return Ok(Screened::Classify);
            }
            checked?;
            if !reads {
                words::check_write_target(absolute, scope)?;
            }
            Ok(Screened::Classify)
        }
        Target::Other => Ok(Screened::Classify),
    }
}

/// Folders and files whose contents a service, an editor or a tool runs by itself later: a
/// workflow, an editor task, a git hook, a shell or package manager configuration.
const RUN_BY_THEMSELVES: &[&str] = &[
    ".github",
    ".gitlab",
    ".gitlab-ci.yml",
    ".circleci",
    ".buildkite",
    "azure-pipelines.yml",
    "jenkinsfile",
    ".vscode",
    ".idea",
    ".husky",
    ".devcontainer",
    ".cargo",
    ".envrc",
    ".npmrc",
    ".yarnrc.yml",
    ".pre-commit-config.yaml",
    "lefthook.yml",
    ".lefthook.yml",
    "lefthook.yaml",
    ".lefthook.yaml",
    ".travis.yml",
    "bitbucket-pipelines.yml",
];

/// Whether a file tool's write to `target` needs no classifier under version 2 of the policy: the
/// screen has nothing against it, the path was resolved on this machine, and nothing on it is run
/// by a service, an editor or a tool by itself. Protected and secret files never get here: the
/// safety floor asks about them first.
#[must_use]
pub fn plain_edit(target: &Target, scope: &Scope) -> bool {
    let Target::Path { absolute, .. } = target else {
        return false;
    };
    let runs_by_itself = |part: &str| {
        // Windows drops dots and spaces at a name's end.
        let part = part.trim_end_matches(['.', ' ']);
        RUN_BY_THEMSELVES
            .iter()
            .any(|name| part.eq_ignore_ascii_case(name))
    };
    scope.local
        && !absolute.split(['/', '\\']).any(runs_by_itself)
        && screen(target, false, scope) == Ok(Screened::Classify)
}

/// The shell that runs a command on this machine.
fn running() -> Dialect {
    if cfg!(windows) {
        Dialect::Cmd
    } else {
        Dialect::Posix
    }
}

fn screen_command(line: &str, scope: &Scope) -> Result<Screened, Stop> {
    screen_line(line, scope, 0)?;
    let git = crate::git_rules::scan(line);
    if git.push || git.may_push {
        return Err(Stop::Publish);
    }
    if scope.local && !walks(line) && in_read_only_set(line, scope) {
        return Ok(Screened::ReadOnly);
    }
    write_targets(line, scope)?;
    Ok(Screened::Classify)
}

/// Every category check of `line`, in each reading that parses. A line neither reading parses
/// is not read; one only the running shell's reading fails on (the `cmd` reader gives up on any
/// bracket, `git commit -m "fix(parser): x"` included) is screened in the other reading, and
/// any listed program named anywhere in its words stops it.
fn screen_line(line: &str, scope: &Scope, depth: usize) -> Result<(), Stop> {
    if depth > MAX_DEPTH || line.chars().count() > MAX_LINE {
        return Err(Stop::Unreadable);
    }
    words::check_secret_markers(line)?;
    // An escaped caret (`^^`) outside quotes leaves a caret for a nested `cmd` to read again
    // (`cmd /c type C^^:\x`): where `cmd` runs, such a line is not read.
    if running() == Dialect::Cmd && forms::nested_caret(line) {
        return Err(Stop::Unreadable);
    }
    let readings = [Dialect::Posix, Dialect::Cmd].map(|dialect| (dialect, analyse(line, dialect)));
    if readings.iter().all(|(_, analysis)| !analysis.parseable) {
        return Err(Stop::Unreadable);
    }
    if readings
        .iter()
        .any(|(dialect, analysis)| *dialect == running() && !analysis.parseable)
    {
        fallback_words(line, scope, depth, running())?;
    }
    for (dialect, analysis) in readings {
        if !analysis.parseable {
            continue;
        }
        let cmd_runs = running() == Dialect::Cmd;
        for redirect in &analysis.redirects {
            if redirect.uncertain
                || forms::unknown_variable(&redirect.target, dialect == Dialect::Posix, cmd_runs)
            {
                return Err(Stop::Unreadable);
            }
            words::check_word(&redirect.target, scope)?;
        }
        for part in &analysis.parts {
            if part.dynamic {
                return Err(Stop::Unreadable);
            }
            let Some(first) = part.core.first() else {
                continue;
            };
            let values: Vec<String> = part.core.iter().map(|raw| value(raw, dialect)).collect();
            for (at, (raw, value)) in part.core.iter().zip(&values).enumerate() {
                if forms::unknown_variable(raw, dialect == Dialect::Posix, cmd_runs)
                    || (dialect == Dialect::Posix && forms::brace_expansion(raw))
                {
                    return Err(Stop::Unreadable);
                }
                let checked =
                    words::check_word(raw, scope).and_then(|()| words::check_word(value, scope));
                if matches!(checked, Err(Stop::Outside(_)))
                    && pack::excuses(line, part, &values, at, scope)
                {
                    continue;
                }
                checked?;
                if forms::unquoted_wildcard(raw, dialect == Dialect::Posix) {
                    words::check_glob(value, scope)?;
                }
            }
            let name = program_name(first);
            programs::check(&name, &values[1..])?;
            if let Some(inner) = programs::inline_command(&name, &values[1..])? {
                screen_line(&inner, scope, depth + 1)?;
            }
        }
    }
    Ok(())
}

/// The words of a line the running shell's reader gave up on (`^` escapes and quotes removed,
/// split at spaces and shell punctuation): each is checked as if it began a command, as a path
/// and as a written path, and for a variable. `shell` is the shell that runs the line.
///
/// Variables are looked for first, in the running shell's syntax (`$` where `sh` runs, `%` and
/// `!` where `cmd` does): a word the shell rewrites is not read, so no program is named from it
/// (`${VAR:-/etc}/x` is not a program `x`). Every system thus stops the same line the same way.
fn fallback_words(line: &str, scope: &Scope, depth: usize, shell: Dialect) -> Result<(), Stop> {
    let flat = value(line, Dialect::Cmd);
    let cmd_runs = shell == Dialect::Cmd;
    let words: Vec<String> = flat
        .split(|c: char| c.is_whitespace() || "'()&|;<>`".contains(c))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    if words
        .iter()
        .any(|word| forms::unknown_variable(word, !cmd_runs, cmd_runs))
    {
        return Err(Stop::Unreadable);
    }
    programs::named_anywhere(line)?;
    for (at, word) in words.iter().enumerate() {
        words::check_word(word, scope)?;
        words::check_write_target(word, scope)?;
        // Quotes are gone here: every wildcard is taken as one a program may expand.
        if forms::unquoted_wildcard(word, false) {
            words::check_glob(word, scope)?;
        }
        // A nested shell's line, as `cmd` passes it on, is screened again.
        let name = crate::rules::reader::name_of(word);
        if let Some(inner) = programs::inline_command(&name, &words[at + 1..])? {
            screen_line(&inner, scope, depth + 1)?;
        }
    }
    Ok(())
}

/// A word as the shell of `dialect` passes it to the program.
fn value(raw: &str, dialect: Dialect) -> String {
    match dialect {
        Dialect::Posix => unquote(raw),
        Dialect::Cmd => {
            // Quotes go; an unquoted caret escapes the next character and goes too.
            let mut out = String::new();
            let mut quoted = false;
            let mut chars = raw.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => quoted = !quoted,
                    '^' if !quoted => out.extend(chars.next()),
                    _ => out.push(c),
                }
            }
            out
        }
    }
}

/// Whether a command of `line` walks folders recursively (`grep -r`, `rg`, `find`, `tree`,
/// `ls -R`, `du`, `dir /s`, `findstr /s`, `where /r`, `Get-ChildItem -Recurse`). Such a line
/// is never run as read-only without the classifier: a walk can follow a link or junction deep
/// inside the folders to somewhere outside, and `Read` rules are only met on named paths.
fn walks(line: &str) -> bool {
    [Dialect::Posix, Dialect::Cmd].into_iter().any(|dialect| {
        analyse(line, dialect).parts.iter().any(|part| {
            let Some(first) = part.core.first() else {
                return false;
            };
            let args: Vec<String> = part.core[1..]
                .iter()
                .map(|raw| value(raw, dialect))
                .collect();
            programs::walks(&program_name(first), &args)
        })
    })
}

/// Whether `line` is in the read-only set, read as if the user had turned it on. Rules play no
/// part here: a line that met a `Read` deny or ask rule never reaches the screen.
fn in_read_only_set(line: &str, scope: &Scope) -> bool {
    let no_rule = |_: &str| None;
    let checker = read_only::Checker {
        cwd: plain(&scope.cwd),
        home: scope.home.as_deref().map(plain),
        walk: true,
        read_rule: &no_rule,
    };
    read_only::classify(line, running(), &checker).read_only
}

/// `path` without Windows' verbatim prefix (`\\?\C:\...`), which the read-only set's path
/// checks do not read.
fn plain(path: &std::path::Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// The files a line writes through redirects: none may be git's internals or agent
/// configuration (paths outside are stopped already).
fn write_targets(line: &str, scope: &Scope) -> Result<(), Stop> {
    for dialect in [Dialect::Posix, Dialect::Cmd] {
        let analysis = analyse(line, dialect);
        for redirect in &analysis.redirects {
            if redirect.kind == RedirectKind::Output {
                words::check_write_target(&redirect.target, scope)?;
            }
        }
        for part in &analysis.parts {
            for raw in part.core.iter().skip(1) {
                words::check_write_target(&value(raw, dialect), scope)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
