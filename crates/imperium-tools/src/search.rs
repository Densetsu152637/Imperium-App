//! `glob` and `grep`: find files by name and search their contents, read-only. The folder to
//! search is checked like `list_dir`'s path; the walk stays inside it (symbolic links are
//! followed only to files that are themselves inside the workspace), skips `.git`, honours
//! `.gitignore` and `.ignore` files unless `include_ignored` is set, and leaves out files a deny
//! rule covers. Results are sorted by path and paged with `offset`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ignore::WalkBuilder;
use regex::RegexBuilder;

use crate::remote_files::{self, Engine, join_path, path_order};
use crate::{ToolError, Workspace};
use imperium_api::RuleAction;
use imperium_api::glob::exact;

/// Default and largest number of results one call returns.
pub(crate) const DEFAULT_RESULTS: usize = 100;
pub(crate) const MAX_RESULTS: usize = 1000;
/// Entries one search may visit before it stops, so a huge tree cannot stall the agent.
pub(crate) const MAX_VISITED: usize = 200_000;
/// Files larger than this are not searched by `grep`.
pub(crate) const MAX_GREP_FILE: u64 = 10 * 1024 * 1024;
/// Longest line `grep` shows, in characters.
const MAX_LINE_CHARS: usize = 300;
/// Most context lines around each match.
pub(crate) const MAX_CONTEXT: usize = 10;
/// Largest text returned from one call, in characters.
pub(crate) const MAX_OUTPUT_CHARS: usize = 100_000;

/// Bytes `grep` reads of a file between two looks at [`Cancel`].
const READ_CHUNK: u64 = 64 * 1024;
/// Lines `grep` matches between two looks at [`Cancel`].
const LINES_PER_CHECK: usize = 4096;

/// Whether the call a local search works for was given up. The search runs on a blocking
/// thread, which dropping the call's future (Stop, a cancelled turn, a withdrawn call) does
/// not end by itself: the search looks here and ends.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cancel(Arc<AtomicBool>);

impl Cancel {
    fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn check(&self) -> Result<(), ToolError> {
        if self.is_set() {
            return Err(ToolError::Io("the search was stopped".into()));
        }
        Ok(())
    }

    /// A guard that gives the search up when it is dropped, held by the call's future.
    pub(crate) fn on_drop(&self) -> CancelOnDrop {
        CancelOnDrop(self.clone())
    }
}

/// See [`Cancel::on_drop`].
pub(crate) struct CancelOnDrop(Cancel);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.0.store(true, Ordering::SeqCst);
    }
}

/// What a test runs at each entry a search visits.
#[cfg(feature = "test-support")]
type Pace = Arc<dyn Fn() + Send + Sync>;

#[cfg(feature = "test-support")]
static PACED: std::sync::Mutex<Vec<(PathBuf, Pace)>> = std::sync::Mutex::new(Vec::new());

/// Test support: `pace` runs at every entry a local search of `folder` visits, so a test can
/// make a slow tree of a small one and count how far a search got.
#[cfg(feature = "test-support")]
pub fn pace_searches_of(folder: &Path, pace: impl Fn() + Send + Sync + 'static) {
    let folder = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    PACED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((folder, Arc::new(pace)));
}

#[cfg(feature = "test-support")]
fn pace_of(base: &Path) -> Option<Pace> {
    let base = base.canonicalize().unwrap_or_else(|_| base.to_path_buf());
    PACED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(folder, _)| *folder == base)
        .map(|(_, pace)| Arc::clone(pace))
}

/// What a search looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub path: String,
    pub include_ignored: bool,
    pub offset: usize,
    pub max_results: usize,
}

/// A walked file.
struct Found {
    full: PathBuf,
}

/// What a walk found.
struct Walked {
    files: Vec<Found>,
    /// Whether it stopped early at [`MAX_VISITED`].
    stopped: bool,
    /// Matching files left out because a rule asks about or denies them.
    withheld: usize,
}

impl Walked {
    /// Notes on what was left out, one per line.
    fn notes(&self) -> String {
        notes_text(self.withheld, self.stopped, false)
    }
}

/// Notes on what a search left out, one per line: files a rule withholds, a walk that stopped
/// early, and (in a remote runtime) ignore files that could not be applied.
fn notes_text(withheld: usize, stopped: bool, ignore_not_applied: bool) -> String {
    [
        (withheld > 0).then(|| {
            format!(
                "\n[{withheld} matching file(s) left out: a permission rule asks about or denies \
                 reading them; use read_file to have the user approve one]"
            )
        }),
        stopped
            .then(|| format!("\n[stopped after {MAX_VISITED} entries: search a smaller folder]")),
        ignore_not_applied.then(|| {
            "\n[ignore files were not applied: git is not available here, or this folder is not \
             in a git work tree; set include_ignored to search everything]"
                .to_string()
        }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The directory walk every search shares: `.git` is skipped, ignore files are honoured when
/// `respect` is set, links are not followed, and entries come sorted by name.
pub(crate) fn walker(base: &Path, respect: bool) -> WalkBuilder {
    let mut builder = WalkBuilder::new(base);
    builder
        .hidden(false)
        .follow_links(false)
        .require_git(false)
        .git_ignore(respect)
        .git_global(respect)
        .git_exclude(respect)
        .ignore(respect)
        .parents(respect)
        .filter_entry(|entry| entry.file_name() != ".git")
        .sort_by_file_name(|a, b| a.cmp(b));
    builder
}

/// Whether a permission rule asks about or denies one of `tools` for the resolved path `full`.
/// A search never asks per file, so it leaves such a file out.
pub(crate) fn withheld_by_rule(workspace: &Workspace, tools: &[&str], full: &Path) -> bool {
    let permissions = workspace.permissions();
    if !permissions.has_ask_or_deny_rules() {
        return false;
    }
    let target = workspace.rule_target_resolved(full);
    tools.iter().any(|name| {
        matches!(
            permissions.evaluate(name, &target),
            Some(RuleAction::Deny | RuleAction::Ask)
        )
    })
}

/// The file a walk entry stands for: itself when it is a file, the target of a link to a file
/// inside the workspace (as for read_file); `None` for anything else.
fn file_of(workspace: &Workspace, entry: &ignore::DirEntry) -> Option<PathBuf> {
    if entry.path_is_symlink() {
        workspace
            .resolve(&entry.path().to_string_lossy())
            .ok()
            .filter(|target| target.is_file())
    } else {
        entry
            .file_type()
            .is_some_and(|kind| kind.is_file())
            .then(|| entry.path().to_path_buf())
    }
}

/// Files under the scope's folder, sorted by path, minus those a rule asks about or denies for
/// `tool` or for `read_file` (a search never asks per file, so it leaves them out).
fn walk(
    workspace: &Workspace,
    tool: &str,
    scope: &Scope,
    cancel: &Cancel,
    mut keep: impl FnMut(&str) -> bool,
) -> Result<Walked, ToolError> {
    if workspace.runtime().is_some() {
        return Err(ToolError::Invalid(format!(
            "{tool} in a remote runtime goes through the runtime's own listing"
        )));
    }
    let base = workspace.resolve(&scope.path)?;
    if !base.exists() {
        return Err(ToolError::Io(format!("{}: no such folder", scope.path)));
    }
    let builder = walker(&base, !scope.include_ignored);
    #[cfg(feature = "test-support")]
    let pace = pace_of(&base);
    let mut found = Vec::new();
    let mut visited = 0;
    let mut stopped = false;
    let mut withheld = 0;
    for entry in builder.build() {
        #[cfg(feature = "test-support")]
        if let Some(pace) = &pace {
            pace();
        }
        cancel.check()?;
        visited += 1;
        if visited > MAX_VISITED {
            stopped = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        let Some(full) = file_of(workspace, &entry) else {
            continue;
        };
        let relative = entry
            .path()
            .strip_prefix(&base)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        // What no file tool may read (the browser profile; under local files only the daemon's
        // protected folders) is not searched at all, and not counted: it is no rule's doing.
        if !keep(&relative) || workspace.withheld_from_walk(&full) {
            continue;
        }
        if withheld_by_rule(workspace, &[tool, "read_file"], &full) {
            withheld += 1;
            continue;
        }
        found.push(Found { full });
    }
    Ok(Walked {
        files: found,
        stopped,
        withheld,
    })
}

/// `pattern` with `{a,b}` alternatives expanded into separate patterns.
fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_string()];
    };
    let Some(close) = pattern[open..].find('}').map(|at| open + at) else {
        return vec![pattern.to_string()];
    };
    let (head, tail) = (&pattern[..open], &pattern[close + 1..]);
    pattern[open + 1..close]
        .split(',')
        .flat_map(|choice| expand_braces(&format!("{head}{choice}{tail}")))
        .collect()
}

/// A file-name pattern: without `/` it matches the file name at any depth (`*.rs`); with one it
/// matches the path relative to the searched folder (`src/**/*.rs`). `{a,b}` alternatives are
/// expanded; matching ignores case on Windows.
#[derive(Debug, Clone)]
struct NamePattern(Vec<String>);

impl NamePattern {
    fn new(pattern: &str) -> Result<Self, ToolError> {
        let pattern = pattern.trim().replace('\\', "/");
        let pattern = pattern.trim_start_matches("./");
        if pattern.is_empty() {
            return Err(ToolError::Invalid("the pattern is empty".into()));
        }
        Ok(NamePattern(expand_braces(pattern)))
    }

    fn matches(&self, relative: &str) -> bool {
        let fold = cfg!(windows);
        let name = relative.rsplit('/').next().unwrap_or(relative);
        self.0.iter().any(|pattern| {
            if pattern.contains('/') {
                exact(pattern, relative, fold)
            } else {
                exact(pattern, name, fold)
            }
        })
    }
}

fn page_note(shown: usize, total: usize, offset: usize, more: bool, noun: &str) -> String {
    if more {
        format!(
            "[showing {noun} {}-{}; more: call again with offset={}]",
            offset + 1,
            offset + shown,
            offset + shown
        )
    } else if offset > 0 && shown == 0 {
        format!("[no {noun} past offset {offset} ({total} in all)]")
    } else {
        String::new()
    }
}

/// Files whose names match `pattern` under the scope's folder.
pub(crate) fn glob_files(
    workspace: &Workspace,
    pattern: &str,
    scope: &Scope,
    cancel: &Cancel,
) -> Result<String, ToolError> {
    let names = NamePattern::new(pattern)?;
    let walked = walk(workspace, "glob", scope, cancel, |relative| {
        names.matches(relative)
    })?;
    let total = walked.files.len();
    let page: Vec<String> = walked
        .files
        .iter()
        .skip(scope.offset)
        .take(scope.max_results)
        .map(|file| workspace.display(&file.full))
        .collect();
    crate::hits::record(page.iter().cloned());
    Ok(glob_text(pattern, scope, total, &page, &walked.notes()))
}

/// What `glob` returns: the page of paths (`total` matched in all), the paging note, then
/// `notes`. Local and remote searches share it, so their output has one form.
fn glob_text(pattern: &str, scope: &Scope, total: usize, page: &[String], notes: &str) -> String {
    let more = scope.offset + page.len() < total;
    let mut out = if page.is_empty() && scope.offset == 0 {
        format!("no files match {pattern}")
    } else {
        page.join("\n")
    };
    let note = page_note(page.len(), total, scope.offset, more, "files");
    if !note.is_empty() {
        out.push('\n');
        out.push_str(&note);
    }
    out.push_str(notes);
    out
}

/// What `grep` looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepQuery {
    pub pattern: String,
    pub glob: Option<String>,
    pub case_insensitive: bool,
    pub context: usize,
}

/// Lines matching a regular expression in the files under the scope's folder, as
/// `path:line:text`, with `path-line-text` context lines and `--` between separate groups.
pub(crate) fn grep_files(
    workspace: &Workspace,
    query: &GrepQuery,
    scope: &Scope,
    cancel: &Cancel,
) -> Result<String, ToolError> {
    let regex = RegexBuilder::new(&query.pattern)
        .case_insensitive(query.case_insensitive)
        .size_limit(1 << 20)
        .build()
        .map_err(|error| ToolError::Invalid(format!("bad pattern: {error}")))?;
    let names = query.glob.as_deref().map(NamePattern::new).transpose()?;
    let walked = walk(workspace, "grep", scope, cancel, |relative| {
        names.as_ref().is_none_or(|names| names.matches(relative))
    })?;
    let context = query.context.min(MAX_CONTEXT);
    let mut page = Page::default();
    let mut out = String::new();
    let mut truncated = false;
    for file in &walked.files {
        cancel.check()?;
        let Ok(metadata) = std::fs::metadata(&file.full) else {
            continue;
        };
        if metadata.len() > MAX_GREP_FILE {
            continue;
        }
        let Some(bytes) = read_searched(&file.full, cancel)? else {
            continue;
        };
        if bytes[..bytes.len().min(8192)].contains(&0) {
            continue; // binary
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let hits = page_hits(&lines, &regex, scope, &mut page, cancel);
        cancel.check()?;
        if !hits.is_empty() {
            let shown_path = workspace.display(&file.full);
            crate::hits::record([shown_path.clone()]);
            truncated = print_hits(&mut out, &shown_path, &lines, &hits, context);
            if truncated {
                break;
            }
        }
        if page.more {
            break;
        }
    }
    let (shown, seen, more) = (page.shown, page.seen, page.more);
    let mut out = grep_text(out, query, scope, (shown, seen), more, truncated);
    out.push_str(&walked.notes());
    Ok(out)
}

/// The bytes of a file `grep` searches, read in pieces so a stop does not wait for a slow
/// read to finish. `None` for a file that cannot be read.
fn read_searched(path: &Path, cancel: &Cancel) -> Result<Option<Vec<u8>>, ToolError> {
    let Ok(mut file) = std::fs::File::open(path) else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    loop {
        cancel.check()?;
        match (&mut file).take(READ_CHUNK).read_to_end(&mut bytes) {
            Ok(0) => return Ok(Some(bytes)),
            Ok(_) if bytes.len() as u64 > MAX_GREP_FILE => return Ok(None),
            Ok(_) => {}
            Err(_) => return Ok(None),
        }
    }
}

/// How far a `grep` has got through the matches: `seen` found so far, `shown` of them on the
/// page, and whether `more` were left for the next page.
#[derive(Debug, Default)]
struct Page {
    seen: usize,
    shown: usize,
    more: bool,
}

/// The indexes of the lines of one file that match `regex` and fall in the page (after the
/// scope's offset, up to its result limit); `page` counts them. It ends early when the search
/// is given up.
fn page_hits(
    lines: &[&str],
    regex: &regex::Regex,
    scope: &Scope,
    page: &mut Page,
    cancel: &Cancel,
) -> Vec<usize> {
    let mut hits = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index % LINES_PER_CHECK == 0 && cancel.is_set() {
            break;
        }
        if !regex.is_match(line) {
            continue;
        }
        page.seen += 1;
        if page.seen <= scope.offset {
            continue;
        }
        if page.shown == scope.max_results {
            page.more = true;
            break;
        }
        page.shown += 1;
        hits.push(index);
    }
    hits
}

/// Appends the lines around each of `hits` to `out` as `path:line:text` (and `path-line-text`
/// context lines, with `--` between separate groups). Returns whether `out` grew past
/// [`MAX_OUTPUT_CHARS`], which ends the output where it is.
fn print_hits(
    out: &mut String,
    shown_path: &str,
    lines: &[&str],
    hits: &[usize],
    context: usize,
) -> bool {
    let mut last_printed: Option<usize> = None;
    for &hit in hits {
        let from = hit.saturating_sub(context);
        let to = (hit + context).min(lines.len() - 1);
        let from = match last_printed {
            Some(last) if from <= last + 1 => last + 1,
            Some(_) if context > 0 => {
                out.push_str("--\n");
                from
            }
            _ => from,
        };
        for (index, line) in lines.iter().enumerate().take(to + 1).skip(from) {
            let separator = if hits.contains(&index) { ':' } else { '-' };
            let line = imperium_api::truncate_chars(line, MAX_LINE_CHARS);
            out.push_str(&format!(
                "{shown_path}{separator}{}{separator}{line}\n",
                index + 1
            ));
            last_printed = Some(index);
        }
        if out.len() > MAX_OUTPUT_CHARS {
            return true;
        }
    }
    if context > 0 {
        out.push_str("--\n");
    }
    false
}

/// What `grep` returns for the lines it printed in `out`: `shown` of `seen` matches were
/// printed; `more` says matches were left for the next page and `truncated` that the output
/// was cut. Local and remote searches share it.
fn grep_text(
    mut out: String,
    query: &GrepQuery,
    scope: &Scope,
    (shown, seen): (usize, usize),
    more: bool,
    truncated: bool,
) -> String {
    if out.is_empty() && scope.offset == 0 {
        out = format!("no matches for {}", query.pattern);
    }
    let note = page_note(shown, seen, scope.offset, more, "matches");
    if !note.is_empty() {
        out.push_str(&note);
        out.push('\n');
    }
    if truncated {
        out.push_str(&format!(
            "[output cut at {MAX_OUTPUT_CHARS} characters: narrow the search, lower context, or page with offset={}]\n",
            scope.offset + shown
        ));
    }
    out.trim_end().to_string()
}

/// [`withheld_by_rule`] for a path inside a remote runtime.
fn withheld_by_rule_remote(workspace: &Workspace, tools: &[&str], full: &str) -> bool {
    let permissions = workspace.permissions();
    if !permissions.has_ask_or_deny_rules() {
        return false;
    }
    let target = workspace.rule_target(full);
    tools.iter().any(|name| {
        matches!(
            permissions.evaluate(name, &target),
            Some(RuleAction::Deny | RuleAction::Ask)
        )
    })
}

/// What a walk of a folder in a remote runtime found.
struct RemoteWalk {
    /// The folder the names are relative to.
    dir: String,
    /// Names relative to `dir` that the pattern keeps and no rule withholds, in walk order.
    files: Vec<String>,
    withheld: usize,
    stopped: bool,
    /// Ignore files were wanted but could not be applied.
    ignore_not_applied: bool,
}

impl RemoteWalk {
    fn notes(&self) -> String {
        notes_text(self.withheld, self.stopped, self.ignore_not_applied)
    }
}

/// [`walk`] for a remote runtime: the runtime lists the files, and the matching, the rules and
/// the order are applied here.
async fn walk_remote(
    workspace: &Workspace,
    tool: &str,
    scope: &Scope,
    mut keep: impl FnMut(&str) -> bool + Send,
) -> Result<RemoteWalk, ToolError> {
    let listing = remote_files::list_files(workspace, &scope.path, scope.include_ignored).await?;
    let (files, withheld) = listing
        .files
        .into_iter()
        .filter(|relative| keep(relative))
        .fold((Vec::new(), 0), |(mut files, withheld), relative| {
            let full = join_path(&listing.dir, &relative);
            if withheld_by_rule_remote(workspace, &[tool, "read_file"], &full) {
                (files, withheld + 1)
            } else {
                files.push(relative);
                (files, withheld)
            }
        });
    Ok(RemoteWalk {
        dir: listing.dir,
        files,
        withheld,
        stopped: listing.stopped,
        ignore_not_applied: !listing.ignore_applied && !scope.include_ignored,
    })
}

/// `glob` in a remote runtime: the same matching, order, paging and notes as [`glob_files`].
pub(crate) async fn glob_remote(
    workspace: &Workspace,
    pattern: &str,
    scope: &Scope,
) -> Result<String, ToolError> {
    let names = NamePattern::new(pattern)?;
    let walked = walk_remote(workspace, "glob", scope, |relative| names.matches(relative)).await?;
    let total = walked.files.len();
    let page: Vec<String> = walked
        .files
        .iter()
        .skip(scope.offset)
        .take(scope.max_results)
        .map(|relative| workspace.display_remote(&join_path(&walked.dir, relative)))
        .collect();
    Ok(glob_text(pattern, scope, total, &page, &walked.notes()))
}

/// One line a remote search printed: its text, and whether it matched (else it is context).
type FileLines = BTreeMap<usize, (String, bool)>;

/// `(path, line number, text, matched)` for each line the search printed.
type Printed = Vec<(String, usize, String, bool)>;

/// The lines of `rg --json` output: one `match` or `context` message for each. Paths and lines
/// that are not UTF-8 text are skipped, and so is any path that is not one of `known` (the
/// listed files the rules let through): `rg` handed a name that is a folder by now walks into
/// it, and nothing found there was asked about.
fn parse_rg(stdout: &str, known: &HashSet<&str>) -> Printed {
    stdout
        .lines()
        .filter_map(|line| {
            let message = serde_json::from_str::<serde_json::Value>(line).ok()?;
            let matched = match message["type"].as_str() {
                Some("match") => true,
                Some("context") => false,
                _ => return None,
            };
            let data = &message["data"];
            let (path, number, text) = (
                data["path"]["text"].as_str()?,
                data["line_number"].as_u64()?,
                data["lines"]["text"].as_str()?,
            );
            if !known.contains(path) {
                return None;
            }
            let number = usize::try_from(number).ok()?;
            let text = text.trim_end_matches(['\n', '\r']);
            Some((path.to_string(), number, text.to_string(), matched))
        })
        .collect()
}

/// The lines of `grep -n -H` output: `path:line:text` for a match, `path-line-text` for context,
/// `--` between groups. A path is told from the rest by being one of `known` (a name may hold a
/// `:` or a `-`).
fn parse_grep(stdout: &str, known: &HashSet<&str>) -> Printed {
    stdout
        .lines()
        .filter(|line| *line != "--")
        .filter_map(|line| {
            line.char_indices().find_map(|(at, separator)| {
                if (separator != ':' && separator != '-') || !known.contains(&line[..at]) {
                    return None;
                }
                let rest = &line[at + 1..];
                let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
                if digits == 0 || !rest[digits..].starts_with(separator) {
                    return None;
                }
                let number = rest[..digits].parse::<usize>().ok()?;
                let text = &rest[digits + 1..];
                Some((
                    line[..at].to_string(),
                    number,
                    text.to_string(),
                    separator == ':',
                ))
            })
        })
        .collect()
}

/// The first line of a search program's standard error that is not about one file it could not
/// read or about a harmless oddity: what a bad pattern leaves there.
fn pattern_error(stderr: &str) -> Option<String> {
    const BENIGN: [&str; 4] = [
        "No such file or directory",
        "Permission denied",
        "Is a directory",
        "warning",
    ];
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !BENIGN.iter().any(|benign| line.contains(benign)))
        .map(str::to_string)
}

/// What a remote search printed, paged.
struct Rendered {
    out: String,
    shown: usize,
    seen: usize,
    more: bool,
    truncated: bool,
}

/// The `path:line:text` form of the printed lines of `files` (shown path, lines, in walk order),
/// paged by `scope`, with `path-line-text` context lines and `--` between groups, as the local
/// search prints them.
fn render_hits(files: &[(String, FileLines)], scope: &Scope, context: usize) -> Rendered {
    let mut done = Rendered {
        out: String::new(),
        shown: 0,
        seen: 0,
        more: false,
        truncated: false,
    };
    'files: for (shown_path, lines) in files {
        let mut picked = Vec::new();
        for (number, (_, matched)) in lines {
            if !*matched {
                continue;
            }
            done.seen += 1;
            if done.seen <= scope.offset {
                continue;
            }
            if done.shown == scope.max_results {
                done.more = true;
                break;
            }
            done.shown += 1;
            picked.push(*number);
        }
        if !picked.is_empty() {
            let mut last_printed: Option<usize> = None;
            for &hit in &picked {
                let from = hit.saturating_sub(context).max(1);
                let to = hit + context;
                let from = match last_printed {
                    Some(last) if from <= last + 1 => last + 1,
                    Some(_) if context > 0 => {
                        done.out.push_str("--\n");
                        from
                    }
                    _ => from,
                };
                for number in from..=to {
                    let Some((text, _)) = lines.get(&number) else {
                        continue;
                    };
                    let separator = if picked.contains(&number) { ':' } else { '-' };
                    let text = imperium_api::truncate_chars(text, MAX_LINE_CHARS);
                    done.out.push_str(&format!(
                        "{shown_path}{separator}{number}{separator}{text}\n"
                    ));
                    last_printed = Some(number);
                }
                if done.out.len() > MAX_OUTPUT_CHARS {
                    done.truncated = true;
                    break 'files;
                }
            }
            if context > 0 {
                done.out.push_str("--\n");
            }
        }
        if done.more {
            break;
        }
    }
    done
}

/// `grep` in a remote runtime: `rg` when the runtime has it, else `grep -E`, over the files the
/// runtime lists (after the name pattern and the permission rules), with the same output form,
/// limits and paging as [`grep_files`].
pub(crate) async fn grep_remote(
    workspace: &Workspace,
    query: &GrepQuery,
    scope: &Scope,
) -> Result<String, ToolError> {
    let tools = remote_files::probe(workspace).await?;
    let Some(engine) = Engine::of(tools) else {
        return Err(ToolError::Invalid(
            "the runtime has neither rg nor grep, so grep cannot search there; use run_command"
                .into(),
        ));
    };
    if engine == Engine::Rg {
        // rg reads the Rust regex syntax too: a bad pattern is refused here as it is locally.
        RegexBuilder::new(&query.pattern)
            .case_insensitive(query.case_insensitive)
            .size_limit(1 << 20)
            .build()
            .map_err(|error| ToolError::Invalid(format!("bad pattern: {error}")))?;
    }
    let names = query.glob.as_deref().map(NamePattern::new).transpose()?;
    let walked = walk_remote(workspace, "grep", scope, |relative| {
        names.as_ref().is_none_or(|names| names.matches(relative))
    })
    .await?;
    let context = query.context.min(MAX_CONTEXT);
    let found = if walked.files.is_empty() {
        remote_files::SearchOutput::default()
    } else {
        // No page shows more than this many matches, so no file needs to print more.
        let max_count = scope.offset.saturating_add(scope.max_results);
        remote_files::search_files(
            workspace,
            &walked.dir,
            engine,
            query,
            (context, max_count),
            &walked.files,
        )
        .await?
    };
    let known: HashSet<&str> = walked.files.iter().map(String::as_str).collect();
    let printed = match engine {
        Engine::Rg => parse_rg(&found.stdout, &known),
        Engine::Grep => parse_grep(&found.stdout, &known),
    };
    if printed.is_empty()
        && let Some(message) = pattern_error(&found.stderr)
    {
        return Err(ToolError::Invalid(format!("bad pattern: {message}")));
    }
    let mut by_file = printed.into_iter().fold(
        HashMap::<String, FileLines>::new(),
        |mut by_file, (path, number, text, matched)| {
            let entry = by_file
                .entry(path)
                .or_default()
                .entry(number)
                .or_insert((text, matched));
            entry.1 |= matched;
            by_file
        },
    );
    let mut paths: Vec<String> = by_file.keys().cloned().collect();
    paths.sort_by(|left, right| path_order(left, right));
    let files: Vec<(String, FileLines)> = paths
        .into_iter()
        .filter_map(|path| {
            let lines = by_file.remove(&path)?;
            let shown = workspace.display_remote(&join_path(&walked.dir, &path));
            Some((shown, lines))
        })
        .collect();
    let rendered = render_hits(&files, scope, context);
    let mut text = grep_text(
        rendered.out,
        query,
        scope,
        (rendered.shown, rendered.seen),
        rendered.more,
        rendered.truncated,
    );
    if found.truncated {
        text.push_str(&format!(
            "\n[the runtime's search output was cut at {} bytes, so matches past that are \
             missing and the counts are low: narrow the path or glob, or lower context]",
            remote_files::SEARCH_BYTES
        ));
    }
    text.push_str(&walked.notes());
    if engine == Engine::Grep {
        text = format!(
            "[the runtime has no rg: searched with its grep -E, whose pattern syntax is not \
             Rust's]\n{text}"
        );
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_api::PermissionRule;
    use imperium_policy::permissions::{Permissions, SharedRules};

    fn glob_files(
        workspace: &Workspace,
        pattern: &str,
        scope: &Scope,
    ) -> Result<String, ToolError> {
        super::glob_files(workspace, pattern, scope, &Cancel::default())
    }

    fn grep_files(
        workspace: &Workspace,
        query: &GrepQuery,
        scope: &Scope,
    ) -> Result<String, ToolError> {
        super::grep_files(workspace, query, scope, &Cancel::default())
    }

    fn scope(path: &str) -> Scope {
        Scope {
            path: path.into(),
            include_ignored: false,
            offset: 0,
            max_results: DEFAULT_RESULTS,
        }
    }

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        std::fs::write(root.join("src/lib.rs"), "fn alpha() {}\nfn beta() {}\n").unwrap();
        std::fs::write(root.join("src/nested/deep.rs"), "// Alpha here\n").unwrap();
        std::fs::write(root.join("src/notes.md"), "alpha notes\n").unwrap();
        std::fs::write(root.join("target/debug/out.rs"), "fn alpha() {}\n").unwrap();
        std::fs::write(root.join("build.log"), "alpha\n").unwrap();
        std::fs::write(root.join(".env"), "ALPHA_KEY=1\n").unwrap();
        dir
    }

    #[test]
    fn glob_matches_names_at_any_depth_and_honours_gitignore() {
        let dir = tree();
        let workspace = Workspace::new(dir.path()).unwrap();
        let found = glob_files(&workspace, "*.rs", &scope(".")).unwrap();
        assert_eq!(found, "src/lib.rs\nsrc/nested/deep.rs");
        let found = glob_files(&workspace, "src/*.{rs,md}", &scope(".")).unwrap();
        assert_eq!(found, "src/lib.rs\nsrc/notes.md");
        let all = Scope {
            include_ignored: true,
            ..scope(".")
        };
        let found = glob_files(&workspace, "*.rs", &all).unwrap();
        assert!(found.contains("target/debug/out.rs"), "{found}");
        let found = glob_files(&workspace, "*.log", &scope(".")).unwrap();
        assert_eq!(found, "no files match *.log");
        let found = glob_files(&workspace, "*.rs", &scope("src/nested")).unwrap();
        assert_eq!(found, "src/nested/deep.rs");
        // A name after `**/` is the whole file name.
        let found = glob_files(&workspace, "**/deep.rs", &scope(".")).unwrap();
        assert_eq!(found, "src/nested/deep.rs");
        let found = glob_files(&workspace, "**/eep.rs", &scope(".")).unwrap();
        assert_eq!(found, "no files match **/eep.rs");
    }

    #[test]
    fn glob_pages_with_offset() {
        let dir = tree();
        let workspace = Workspace::new(dir.path()).unwrap();
        let first = Scope {
            max_results: 1,
            ..scope(".")
        };
        let found = glob_files(&workspace, "*.rs", &first).unwrap();
        assert!(found.starts_with("src/lib.rs\n"), "{found}");
        assert!(found.contains("offset=1"), "{found}");
        let second = Scope { offset: 1, ..first };
        assert_eq!(
            glob_files(&workspace, "*.rs", &second).unwrap(),
            "src/nested/deep.rs"
        );
    }

    #[test]
    fn grep_finds_lines_with_context_and_options() {
        let dir = tree();
        let workspace = Workspace::new(dir.path()).unwrap();
        let query = |pattern: &str| GrepQuery {
            pattern: pattern.into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        let found = grep_files(&workspace, &query("alpha"), &scope(".")).unwrap();
        assert!(found.contains("src/lib.rs:1:fn alpha() {}"), "{found}");
        assert!(found.contains("src/notes.md:1:alpha notes"), "{found}");
        assert!(!found.contains("deep.rs"), "case matters: {found}");
        assert!(!found.contains("target/"), "ignored: {found}");
        assert!(!found.contains("build.log"), "ignored: {found}");

        let insensitive = GrepQuery {
            case_insensitive: true,
            glob: Some("*.rs".into()),
            ..query("alpha")
        };
        let found = grep_files(&workspace, &insensitive, &scope(".")).unwrap();
        assert!(
            found.contains("src/nested/deep.rs:1:// Alpha here"),
            "{found}"
        );
        assert!(!found.contains("notes.md"), "{found}");

        let around = GrepQuery {
            context: 1,
            ..query("beta")
        };
        let found = grep_files(&workspace, &around, &scope("src")).unwrap();
        assert!(found.contains("src/lib.rs-1-fn alpha() {}"), "{found}");
        assert!(found.contains("src/lib.rs:2:fn beta() {}"), "{found}");

        assert!(matches!(
            grep_files(&workspace, &query("("), &scope(".")),
            Err(ToolError::Invalid(_))
        ));
        let paged = Scope {
            max_results: 1,
            ..scope(".")
        };
        let found = grep_files(&workspace, &query("alpha"), &paged).unwrap();
        assert!(found.contains("offset=1"), "{found}");
    }

    #[test]
    fn searches_stay_inside_the_workspace_and_skip_denied_files() {
        let dir = tree();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.rs"), "alpha\n").unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let elsewhere = Scope {
            path: outside.path().to_string_lossy().to_string(),
            ..scope(".")
        };
        assert!(matches!(
            glob_files(&workspace, "*.rs", &elsewhere),
            Err(ToolError::OutsideWorkspace(_))
        ));
        assert!(matches!(
            glob_files(&workspace, "*", &scope("..")),
            Err(ToolError::OutsideWorkspace(_))
        ));

        let query = GrepQuery {
            pattern: "ALPHA".into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        assert!(
            grep_files(&workspace, &query, &scope("."))
                .unwrap()
                .contains(".env:1:")
        );
        let denied = Workspace::new(dir.path())
            .unwrap()
            .with_permissions(Permissions::new(
                SharedRules::new(vec![PermissionRule {
                    tool: "*".into(),
                    pattern: ".env".into(),
                    action: RuleAction::Deny,
                }]),
                SharedRules::default(),
            ));
        let found = grep_files(&denied, &query, &scope(".")).unwrap();
        assert!(!found.contains(".env"), "{found}");
        assert!(found.contains("1 matching file(s) left out"), "{found}");
        assert!(
            !glob_files(&denied, ".*", &scope("."))
                .unwrap()
                .contains(".env")
        );

        // A file an ask rule guards for read_file is left out too: a search cannot ask.
        let asked = Workspace::new(dir.path())
            .unwrap()
            .with_permissions(Permissions::new(
                SharedRules::default(),
                SharedRules::new(vec![PermissionRule {
                    tool: "read_file".into(),
                    pattern: ".env".into(),
                    action: RuleAction::Ask,
                }]),
            ));
        let found = grep_files(&asked, &query, &scope(".")).unwrap();
        assert!(!found.contains(".env:1:"), "{found}");
        assert!(found.contains("1 matching file(s) left out"), "{found}");
        let listed = glob_files(&asked, ".env", &scope(".")).unwrap();
        assert!(listed.starts_with("no files match"), "{listed}");
        assert!(listed.contains("left out"), "{listed}");
    }

    #[test]
    fn a_search_never_reads_the_browser_profile() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("data").join("browser");
        std::fs::create_dir_all(profile.join("Default")).unwrap();
        std::fs::write(profile.join("Local State"), "ALPHA key\n").unwrap();
        std::fs::write(profile.join("Default").join("Preferences"), "ALPHA\n").unwrap();
        std::fs::write(dir.path().join("notes.md"), "ALPHA\n").unwrap();
        imperium_policy::permissions::refuse_access_under(&profile);
        let workspace = Workspace::new(dir.path()).unwrap();
        let query = GrepQuery {
            pattern: "ALPHA".into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        let found = grep_files(&workspace, &query, &scope(".")).unwrap();
        assert!(found.contains("notes.md:1:"), "{found}");
        assert!(!found.contains("browser"), "{found}");
        let listed = glob_files(&workspace, "*", &scope(".")).unwrap();
        assert!(listed.contains("notes.md"), "{listed}");
        assert!(!listed.contains("browser"), "{listed}");
        // Searching the profile itself is refused like reading it.
        assert!(grep_files(&workspace, &query, &scope("data/browser")).is_err());
    }

    #[test]
    fn local_files_only_searches_leave_out_the_daemons_protected_folders() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("fake-config");
        let data = dir.path().join("fake-data");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(data.join("sessions")).unwrap();
        std::fs::create_dir_all(data.join("scratch")).unwrap();
        std::fs::write(config.join("config.toml"), "ALPHA secret\n").unwrap();
        std::fs::write(data.join("sessions").join("s.jsonl"), "ALPHA\n").unwrap();
        std::fs::write(data.join("scratch").join("notes.txt"), "ALPHA\n").unwrap();
        std::fs::write(dir.path().join("notes.md"), "ALPHA\n").unwrap();
        let workspace = Workspace::new(dir.path())
            .unwrap()
            .with_scratch(&data.join("scratch"))
            .with_protected_folders([&config, &data])
            .with_profile(imperium_policy::AgentProfile::new(
                imperium_policy::profile::ProfileRules {
                    local_files_only: true,
                    ..Default::default()
                },
            ));
        let query = GrepQuery {
            pattern: "ALPHA".into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        let found = grep_files(&workspace, &query, &scope(".")).unwrap();
        assert!(found.contains("notes.md:1:"), "{found}");
        assert!(found.contains("scratch"), "{found}");
        assert!(!found.contains("config.toml"), "{found}");
        assert!(!found.contains("s.jsonl"), "{found}");
        let listed = glob_files(&workspace, "*", &scope(".")).unwrap();
        assert!(listed.contains("notes.md"), "{listed}");
        assert!(!listed.contains("config.toml"), "{listed}");
        assert!(!listed.contains("s.jsonl"), "{listed}");
    }

    fn lines(printed: &[(usize, &str, bool)]) -> FileLines {
        printed
            .iter()
            .map(|(number, text, matched)| (*number, ((*text).to_string(), *matched)))
            .collect()
    }

    #[test]
    fn rg_json_parses_to_printed_lines() {
        let stdout = concat!(
            r#"{"type":"begin","data":{"path":{"text":"src/a b.rs"}}}"#,
            "\n",
            r#"{"type":"context","data":{"path":{"text":"src/a b.rs"},"lines":{"text":"// before\n"},"line_number":1}}"#,
            "\n",
            r#"{"type":"match","data":{"path":{"text":"src/a b.rs"},"lines":{"text":"fn alpha() {}\r\n"},"line_number":2,"submatches":[]}}"#,
            "\n",
            r#"{"type":"match","data":{"path":{"bytes":"/w=="},"lines":{"text":"x\n"},"line_number":1}}"#,
            "\n",
            r#"{"type":"summary","data":{}}"#,
            "\nnot json\n",
        );
        let known: HashSet<&str> = ["src/a b.rs"].into();
        assert_eq!(
            parse_rg(stdout, &known),
            [
                ("src/a b.rs".to_string(), 1, "// before".to_string(), false),
                (
                    "src/a b.rs".to_string(),
                    2,
                    "fn alpha() {}".to_string(),
                    true
                ),
            ]
        );
    }

    #[test]
    fn rg_lines_from_a_path_that_was_not_listed_are_dropped() {
        // `vendor/sub` was a submodule folder handed over as a name; rg walked into it and
        // printed a file no rule was asked about. Only the listed name's lines are kept.
        let stdout = concat!(
            r#"{"type":"match","data":{"path":{"text":"vendor/sub/.env"},"lines":{"text":"KEY=secret\n"},"line_number":1}}"#,
            "\n",
            r#"{"type":"match","data":{"path":{"text":"./src/lib.rs"},"lines":{"text":"KEY\n"},"line_number":3}}"#,
            "\n",
            r#"{"type":"match","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"KEY\n"},"line_number":4}}"#,
            "\n",
        );
        let known: HashSet<&str> = ["vendor/sub", "src/lib.rs"].into();
        assert_eq!(
            parse_rg(stdout, &known),
            [("src/lib.rs".to_string(), 4, "KEY".to_string(), true)]
        );
    }

    #[test]
    fn grep_output_parses_by_known_path() {
        let known: HashSet<&str> = ["src/a-1-b.rs", "x:y.txt", "plain.rs"].into();
        let stdout = "src/a-1-b.rs:3:let a = 1-2:3;\nsrc/a-1-b.rs-4-context\n--\n\
                      x:y.txt:7:hit\nplain.rs:12:ok\nunknown.rs:1:ignored\nplain.rs:x:bad\n";
        assert_eq!(
            parse_grep(stdout, &known),
            [
                (
                    "src/a-1-b.rs".to_string(),
                    3,
                    "let a = 1-2:3;".to_string(),
                    true
                ),
                ("src/a-1-b.rs".to_string(), 4, "context".to_string(), false),
                ("x:y.txt".to_string(), 7, "hit".to_string(), true),
                ("plain.rs".to_string(), 12, "ok".to_string(), true),
            ]
        );
    }

    #[test]
    fn a_bad_pattern_is_told_from_an_unreadable_file() {
        let bad = r"grep: Unmatched ( or \(";
        assert_eq!(pattern_error(&format!("{bad}\n")).as_deref(), Some(bad));
        let benign = "rg: ./gone: No such file or directory (os error 2)\n\
                      grep: warning: stray backslash\n";
        assert_eq!(pattern_error(benign), None);
    }

    #[test]
    fn remote_hits_print_like_the_local_search_and_page() {
        let files = vec![
            (
                "src/lib.rs".to_string(),
                lines(&[
                    (1, "fn alpha() {}", false),
                    (2, "fn beta() {}", true),
                    (3, "x", false),
                ]),
            ),
            (
                "src/more.rs".to_string(),
                lines(&[(10, "beta again", true), (30, "beta far", true)]),
            ),
        ];
        let first = render_hits(&files, &scope("."), 1);
        assert_eq!(
            first.out,
            "src/lib.rs-1-fn alpha() {}\nsrc/lib.rs:2:fn beta() {}\nsrc/lib.rs-3-x\n--\n\
             src/more.rs:10:beta again\n--\nsrc/more.rs:30:beta far\n--\n"
        );
        assert_eq!((first.shown, first.seen, first.more), (3, 3, false));
        let paged = Scope {
            max_results: 1,
            ..scope(".")
        };
        let one = render_hits(&files, &paged, 0);
        assert_eq!(one.out, "src/lib.rs:2:fn beta() {}\n");
        assert!(one.more);
        assert!(
            grep_text(
                one.out,
                &GrepQuery {
                    pattern: "beta".into(),
                    glob: None,
                    case_insensitive: false,
                    context: 0
                },
                &paged,
                (one.shown, one.seen),
                one.more,
                false
            )
            .contains("offset=1")
        );
        let later = Scope {
            offset: 2,
            ..scope(".")
        };
        let rest = render_hits(&files, &later, 0);
        assert_eq!(rest.out, "src/more.rs:30:beta far\n");
    }

    #[test]
    fn notes_say_what_was_left_out() {
        assert_eq!(notes_text(0, false, false), "");
        let all = notes_text(2, true, true);
        assert!(all.contains("2 matching file(s) left out"), "{all}");
        assert!(all.contains("stopped after 200000 entries"), "{all}");
        assert!(all.contains("ignore files were not applied"), "{all}");
        let paths = ["a/b", "a.txt", "a", "b"];
        let mut sorted = paths.to_vec();
        sorted.sort_by(|left, right| path_order(left, right));
        assert_eq!(sorted, ["a", "a/b", "a.txt", "b"]);
    }

    #[test]
    fn braces_expand_into_alternatives() {
        assert_eq!(expand_braces("*.{ts,tsx}"), ["*.ts", "*.tsx"]);
        assert_eq!(expand_braces("{a,b}/{c,d}").len(), 4);
        assert_eq!(expand_braces("plain"), ["plain"]);
    }

    #[test]
    fn local_grep_hits_page_by_offset_and_limit_and_print_with_context() {
        let regex = regex::Regex::new("hit").unwrap();
        let lines = ["a", "hit 1", "b", "c", "d", "hit 2", "e"];
        let scope = Scope {
            path: ".".into(),
            include_ignored: false,
            offset: 0,
            max_results: 1,
        };
        let mut page = Page::default();
        let hits = page_hits(&lines, &regex, &scope, &mut page, &Cancel::default());
        assert_eq!(hits, [1]);
        assert!(page.more);
        assert_eq!((page.seen, page.shown), (2, 1));

        let mut out = String::new();
        assert!(!print_hits(&mut out, "f.txt", &lines, &[1, 5], 1));
        assert_eq!(
            out,
            "f.txt-1-a\nf.txt:2:hit 1\nf.txt-3-b\n--\nf.txt-5-d\nf.txt:6:hit 2\nf.txt-7-e\n--\n"
        );
    }

    #[test]
    fn a_search_given_up_ends_without_a_result() {
        let dir = tree();
        let workspace = Workspace::new(dir.path()).unwrap();
        let cancel = Cancel::default();
        drop(cancel.on_drop());
        let query = GrepQuery {
            pattern: "alpha".into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        for result in [
            super::glob_files(&workspace, "*", &scope("."), &cancel),
            super::grep_files(&workspace, &query, &scope("."), &cancel),
        ] {
            assert!(matches!(&result, Err(ToolError::Io(why)) if why.contains("stopped")));
        }
        assert!(read_searched(&dir.path().join("src/lib.rs"), &cancel).is_err());
    }

    /// Dropping a call's future (what Stop, a cancelled turn and a withdrawn call come to)
    /// ends the walk it started, which runs on a thread of its own.
    #[tokio::test]
    async fn dropping_a_search_call_ends_its_walk_within_a_second() {
        use std::sync::atomic::AtomicUsize;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        for index in 0..200 {
            std::fs::write(dir.path().join(format!("{index}.txt")), "alpha\n").unwrap();
        }
        // 50 ms an entry: ten seconds for the whole tree.
        let visited = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&visited);
        pace_searches_of(dir.path(), move || {
            count.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
        });
        let workspace = Workspace::new(dir.path()).unwrap();
        for (name, arguments) in [
            ("glob", r#"{"pattern": "*"}"#),
            ("grep", r#"{"pattern": "alpha"}"#),
        ] {
            let call = crate::Invocation::parse(name, arguments).unwrap();
            let before = visited.load(Ordering::SeqCst);
            let began = Instant::now();
            let ran = tokio::time::timeout(Duration::from_millis(300), call.execute(&workspace));
            assert!(ran.await.is_err(), "{name} is still walking");
            // At most the entry it was on is finished after the drop.
            tokio::time::sleep(Duration::from_millis(400)).await;
            let at_drop = visited.load(Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert_eq!(visited.load(Ordering::SeqCst), at_drop, "{name} went on");
            assert!(
                at_drop > before && at_drop - before < 100,
                "{name}: {at_drop}"
            );
            assert!(began.elapsed() < Duration::from_secs(5), "{name}");
        }
    }

    #[test]
    fn notes_say_what_a_search_left_out() {
        assert_eq!(notes_text(0, false, false), "");
        let all = notes_text(2, true, true);
        assert!(all.starts_with("\n[2 matching file(s) left out"));
        assert!(all.contains("[stopped after"));
        assert!(all.ends_with("search everything]"));
    }
}
