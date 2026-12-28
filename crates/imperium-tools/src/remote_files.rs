//! File and command tools for a remote workspace: every call is a short `sh -c` script run in
//! the runtime (`cat`, `ls`, `mkdir -p` with `cat >` fed from standard input), so nothing but a
//! POSIX shell is needed there.

use std::cmp::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use crate::processes::{Foreground, STOP_CALL, remote_marker, session_over};
use crate::runtime::{ProcessSpec, Remote, RunOutput, Runner, sh_quote, stop_reached};
use crate::search::{GrepQuery, MAX_GREP_FILE, MAX_OUTPUT_CHARS, MAX_VISITED};
use crate::workspace::RemoteFolders;
use crate::{ToolError, Workspace};

/// How long one file operation may take in the runtime.
const FILE_TIMEOUT: Duration = Duration::from_secs(60);

/// Runs `script` in the runtime. Its client is a command on this machine, capped under the
/// workspace's session and environment.
async fn run(
    workspace: &Workspace,
    remote: &RemoteFolders,
    script: &str,
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<RunOutput, ToolError> {
    let spec = remote.target.command(&remote.folders[0], script);
    crate::caps::with_scope(
        workspace.cap_scope().clone(),
        remote.runner.run(&spec, stdin, timeout),
    )
    .await
}

/// The workspace's runtime, for an operation run through its client (`docker exec`, `wsl.exe`,
/// `ssh`), a process on this machine: refused in a workspace without host processes, before the
/// runner is asked to start anything. Every operation here starts with it.
fn remote(workspace: &Workspace) -> Result<&RemoteFolders, ToolError> {
    workspace.check_host_processes()?;
    workspace
        .remote_folders()
        .ok_or_else(|| ToolError::Io("not a remote workspace".into()))
}

/// A failed operation's message, naming the path the agent gave.
fn failed(shown: &str, output: &RunOutput) -> ToolError {
    let message = output.message();
    ToolError::Io(if message.is_empty() {
        format!("{shown}: failed in the runtime")
    } else {
        format!("{shown}: {message}")
    })
}

pub(crate) async fn read_bytes(workspace: &Workspace, path: &str) -> Result<Vec<u8>, ToolError> {
    let remote = remote(workspace)?;
    let full = workspace.resolve_remote(path, false)?;
    let output = run(
        workspace,
        remote,
        &format!("cat -- {}", sh_quote(&full)),
        None,
        FILE_TIMEOUT,
    )
    .await?;
    if !output.success() {
        if output.message().contains("Is a directory") {
            return Err(ToolError::Invalid(format!(
                "{path} is a directory; use list_dir to see what is in it"
            )));
        }
        return Err(failed(path, &output));
    }
    Ok(output.stdout)
}

pub(crate) async fn read_text(workspace: &Workspace, path: &str) -> Result<String, ToolError> {
    String::from_utf8(read_bytes(workspace, path).await?)
        .map_err(|_| ToolError::Invalid(format!("{path} is not UTF-8 text")))
}

/// Whether two paths reach one file there: symlinks followed, hard links by their inode. An
/// answer that cannot be had is an error.
pub(crate) async fn same_file(workspace: &Workspace, a: &str, b: &str) -> Result<bool, ToolError> {
    let remote = remote(workspace)?;
    let script = format!(
        "if [ {} -ef {} ]; then echo same; else echo distinct; fi",
        sh_quote(&workspace.resolve_remote(a, false)?),
        sh_quote(&workspace.resolve_remote(b, false)?)
    );
    let output = run(workspace, remote, &script, None, FILE_TIMEOUT).await?;
    match String::from_utf8_lossy(&output.stdout).trim() {
        "same" if output.success() => Ok(true),
        "distinct" if output.success() => Ok(false),
        _ => Err(failed(b, &output)),
    }
}

/// Writes `content` to `path` (making its folder), returning the path as shown to the model.
pub(crate) async fn write(
    workspace: &Workspace,
    path: &str,
    content: &[u8],
) -> Result<String, ToolError> {
    let remote = remote(workspace)?;
    let full = workspace.resolve_remote(path, true)?;
    let parent = full.rsplit_once('/').map_or("/", |(parent, _)| parent);
    let parent = if parent.is_empty() { "/" } else { parent };
    let script = format!(
        "mkdir -p -- {} && cat > {}",
        sh_quote(parent),
        sh_quote(&full)
    );
    let output = run(workspace, remote, &script, Some(content), FILE_TIMEOUT).await?;
    if !output.success() {
        return Err(failed(path, &output));
    }
    Ok(workspace.display_remote(&full))
}

pub(crate) async fn list(
    workspace: &Workspace,
    path: &str,
    offset: usize,
) -> Result<String, ToolError> {
    let remote = remote(workspace)?;
    let full = workspace.resolve_remote(path, false)?;
    let output = run(
        workspace,
        remote,
        &format!("ls -1Ap -- {}", sh_quote(&full)),
        None,
        FILE_TIMEOUT,
    )
    .await?;
    if !output.success() {
        return Err(failed(path, &output));
    }
    let mut entries: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim_end_matches('\r').to_string())
        .filter(|line| !line.is_empty())
        .collect();
    entries.sort();
    Ok(crate::files::page_listing(
        &workspace.display_remote(&full),
        &entries,
        offset,
    ))
}

/// The paths under the folder `path`, relative to it; `None` when it is not a folder.
pub(crate) async fn entries(
    workspace: &Workspace,
    path: &str,
    limit: usize,
) -> Result<Option<Vec<String>>, ToolError> {
    let remote = remote(workspace)?;
    let full = workspace.resolve_remote(path, false)?;
    let quoted = sh_quote(&full);
    let script = format!(
        "if [ -d {quoted} ] && [ ! -L {quoted} ]; then cd -- {quoted} && find . -mindepth 1 -print0 && printf '/end\\0'; else exit 3; fi"
    );
    let output = run(workspace, remote, &script, None, FILE_TIMEOUT).await?;
    if output.code == Some(3) {
        return Ok(None);
    }
    // The mark says the listing is whole.
    if !output.success() || !output.stdout.ends_with(b"/end\0") {
        return Err(ToolError::Io(format!(
            "{path}: its contents could not be listed; not moved"
        )));
    }
    let found: Vec<String> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty() && *entry != b"/end")
        .map(|entry| {
            String::from_utf8_lossy(entry)
                .trim_start_matches("./")
                .to_string()
        })
        .collect();
    if found.len() > limit {
        return Err(ToolError::Invalid(format!(
            "{path}: holds too many entries to check; not moved"
        )));
    }
    Ok(Some(found))
}

/// The script of a move inside the runtime. Across file systems it copies beside the
/// destination, compares, and removes the source only when they match.
fn move_script(from: &str, to: &str, overwrite: bool) -> String {
    let (f, t) = (sh_quote(from), sh_quote(to));
    let parent = to.rsplit_once('/').map_or("/", |(parent, _)| parent);
    let parent = sh_quote(if parent.is_empty() { "/" } else { parent });
    let partial = sh_quote(&format!("{to}.imperium-moving"));
    let exists = if overwrite {
        // A folder is never replaced, nor anything by a folder.
        format!(
            "if [ -e {t} ] || [ -L {t} ]; then if [ -d {t} ] || [ -d {f} ]; then echo 'a folder is never replaced' >&2; exit 1; fi; fi"
        )
    } else {
        format!(
            "if [ -e {t} ] || [ -L {t} ]; then echo 'the destination already exists' >&2; exit 1; fi"
        )
    };
    format!(
        "[ -e {f} ] || [ -L {f} ] || {{ echo 'the source does not exist' >&2; exit 1; }}; \
         {exists}; mkdir -p -- {parent} || exit 1; \
         if [ \"$(stat -c %d -- {f})\" = \"$(stat -c %d -- {parent})\" ]; then mv -f -- {f} {t}; else \
         [ ! -e {partial} ] || exit 1; \
         if cp -a -- {f} {partial} && diff -r --no-dereference -- {f} {partial} >/dev/null && mv -f -- {partial} {t}; \
         then rm -rf -- {f}; else rm -rf -- {partial}; echo 'the copy failed; the source is unchanged' >&2; exit 1; fi; fi"
    )
}

pub(crate) async fn move_path(
    workspace: &Workspace,
    source: &str,
    destination: &str,
    overwrite: bool,
) -> Result<String, ToolError> {
    let remote = remote(workspace)?;
    let from = workspace.resolve_remote(source, true)?;
    let to = workspace.resolve_remote(destination, true)?;
    if from == to || to.starts_with(&format!("{from}/")) {
        return Err(ToolError::Invalid(format!(
            "{destination}: is {source} or inside it"
        )));
    }
    if workspace.root_display().starts_with(&from) {
        return Err(ToolError::Invalid(format!(
            "{source}: is the workspace folder; not moved"
        )));
    }
    let script = move_script(&from, &to, overwrite);
    let output = run(workspace, remote, &script, None, FILE_TIMEOUT).await?;
    if !output.success() {
        return Err(failed(source, &output));
    }
    Ok(format!("moved {source} to {destination}"))
}

/// Runs a command line in the root folder inside the runtime.
pub(crate) async fn command(
    workspace: &Workspace,
    line: &str,
    timeout: Duration,
) -> Result<RunOutput, ToolError> {
    run(workspace, remote(workspace)?, line, None, timeout).await
}

/// The call that ends a foreground command in the runtime. The command stays counted until this is
/// dropped, so [`crate::Processes::stop_all_now`] waits for a call that is being made.
struct StopCall {
    runner: Arc<dyn Runner>,
    spec: ProcessSpec,
    _counted: Arc<Foreground>,
}

impl StopCall {
    /// Makes the call, on a thread that may block; whether the runtime confirmed the stop.
    fn make(self) -> bool {
        self.runner
            .run_blocking(&self.spec, STOP_CALL)
            .is_ok_and(|output| stop_reached(&output.stdout))
    }
}

/// Makes its [`StopCall`] when it is dropped with it: the caller gave the command up (a bridged
/// call whose session is stopped, a cancelled turn), which here ends only the client.
struct StopOnDrop(Option<StopCall>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let Some(call) = self.0.take() else {
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn_blocking(move || call.make());
            }
            Err(_) => {
                call.make();
            }
        }
    }
}

/// Runs an agent's foreground command in the root folder inside the runtime. When the session's
/// commands are ended for good ([`crate::Processes::stop_all_now`]), or the caller drops this
/// before the command ended, the command is ended in the runtime as well as its client here. None
/// starts once the session's commands are ended for good.
pub(crate) async fn foreground(
    workspace: &Workspace,
    line: &str,
    timeout: Duration,
) -> Result<RunOutput, ToolError> {
    let remote = remote(workspace)?;
    let marker = remote_marker("fg");
    let script = Remote::foreground_script(line, &marker);
    // Counted until the command is gone, so whoever ends it can wait for that.
    let counted = Arc::new(workspace.processes().foreground());
    // Registered before the command starts, so a halt sent meanwhile is not missed.
    let mut halted = std::pin::pin!(counted.halted());
    halted.as_mut().enable();
    if counted.closed() {
        return Err(session_over());
    }
    let mut stop = StopOnDrop(Some(StopCall {
        runner: Arc::clone(&remote.runner),
        // Run from `/`: the workspace folder may be gone by now, and the stop needs none.
        spec: remote
            .target
            .command("/", &Remote::stop_foreground_script(&marker)),
        _counted: Arc::clone(&counted),
    }));
    // Dropping the run, as a halt does here, ends the client.
    let finished = tokio::select! {
        biased;
        () = halted => None,
        output = run(workspace, remote, &script, None, timeout) => Some(output),
    };
    let call = stop.0.take();
    if let Some(output) = finished {
        return output;
    }
    let reached = tokio::task::spawn_blocking(move || call.is_some_and(StopCall::make))
        .await
        .unwrap_or(false);
    if reached {
        return Err(session_over());
    }
    Err(ToolError::Io(
        "stopped: the run ended, but the runtime did not confirm that it stopped the command, so \
         it may still be running there"
            .into(),
    ))
}

/// What the runtime has installed, as one probe found it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tools {
    pub rg: bool,
    pub grep: bool,
    pub git: bool,
    pub setsid: bool,
    /// `xargs -0` takes a NUL-separated list on standard input.
    pub xargs0: bool,
    /// `head -z` cuts a NUL-separated list.
    pub head_z: bool,
    /// `head -c` cuts output at a byte count.
    pub head_c: bool,
}

/// The script that finds out what the runtime has: one `has <tool>` line for each.
const PROBE_SCRIPT: &str = r#"for t in rg grep git setsid; do if command -v "$t" >/dev/null 2>&1; then echo "has $t"; fi; done
if printf 'a\0b\0' | xargs -0 printf '%s\n' >/dev/null 2>&1; then echo "has xargs0"; fi
if printf 'a\0b\0' | head -z -n 1 >/dev/null 2>&1; then echo "has head_z"; fi
if printf 'ab' | head -c 1 >/dev/null 2>&1; then echo "has head_c"; fi"#;

/// What a probe's output says the runtime has.
fn parse_probe(stdout: &str) -> Tools {
    let mut tools = Tools::default();
    for line in stdout.lines() {
        match line.trim() {
            "has rg" => tools.rg = true,
            "has grep" => tools.grep = true,
            "has git" => tools.git = true,
            "has setsid" => tools.setsid = true,
            "has xargs0" => tools.xargs0 = true,
            "has head_z" => tools.head_z = true,
            "has head_c" => tools.head_c = true,
            _ => {}
        }
    }
    tools
}

/// What the runtime has installed, asked once per workspace (and its copies) and kept.
pub(crate) async fn probe(workspace: &Workspace) -> Result<Tools, ToolError> {
    let remote = remote(workspace)?;
    let known = *remote.probed.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(tools) = known {
        return Ok(tools);
    }
    let output = run(workspace, remote, PROBE_SCRIPT, None, FILE_TIMEOUT).await?;
    if !output.success() {
        return Err(failed("the runtime", &output));
    }
    let tools = parse_probe(&String::from_utf8_lossy(&output.stdout));
    *remote.probed.lock().unwrap_or_else(PoisonError::into_inner) = Some(tools);
    Ok(tools)
}

/// The files under a folder, as the runtime listed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteListing {
    /// The folder the names are relative to (an absolute path in the runtime).
    pub dir: String,
    /// Names relative to `dir`, sorted the way a directory walk sorts them.
    pub files: Vec<String>,
    /// Whether `.gitignore` and the other ignore files were applied (git listed the files).
    pub ignore_applied: bool,
    /// Whether the list was cut at the limit.
    pub stopped: bool,
}

/// `parent/name`, without a doubled `/` at the root.
pub(crate) fn join_path(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// How a directory walk orders paths: name by name, so `a/b` comes before `a.txt`.
pub(crate) fn path_order(left: &str, right: &str) -> Ordering {
    left.split('/').cmp(right.split('/'))
}

/// The word between git's tracked and untracked names in a listing. A tracked entry never
/// equals it: each carries its mode, object and stage in front of the name.
const OTHERS: &str = "others";

/// The script that lists the files under `dir`, NUL-separated and after a first word saying how
/// (`git`, `find`, or `file` when `dir` is a file, which is then the only name, in full). `dir`
/// is the only text put into it, as one quoted word. Git lists its tracked entries with their
/// modes (`ls-files -s`, so a submodule's gitlink can be told and left out), then [`OTHERS`],
/// then the untracked names (where a nested repository shows as `dir/`, also left out).
fn list_script(dir: &str, include_ignored: bool, tools: Tools, limit: usize) -> String {
    let dir = sh_quote(dir);
    // One more than the limit, so a longer list can be told from one that fits (and one more
    // for git's word between its two lists).
    let cut = |more: usize| {
        if tools.head_z {
            format!(" | head -z -n {}", limit + more)
        } else {
            String::new()
        }
    };
    let find = format!("find . -name .git -prune -o -type f -print0{}", cut(1));
    let listing = if tools.git && !include_ignored {
        format!(
            "if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then printf 'git\\0'; \
             {{ git ls-files -z -s; printf '{OTHERS}\\0'; \
             git ls-files -z -o --exclude-standard; }}{}; \
             else printf 'find\\0'; {find}; fi",
            cut(2)
        )
    } else {
        format!("printf 'find\\0'; {find}")
    };
    format!(
        "if [ -f {dir} ]; then printf 'file\\0%s\\0' {dir}; exit 0; fi; \
         cd -- {dir} || exit 3; {listing}"
    )
}

/// What a listing script printed, as a listing of `dir`.
fn parse_listing(dir: &str, stdout: &[u8], limit: usize) -> Result<RemoteListing, ToolError> {
    let mut words = stdout
        .split(|byte| *byte == 0)
        .filter(|word| !word.is_empty())
        .map(|word| String::from_utf8_lossy(word).into_owned());
    let how = words.next().unwrap_or_default();
    let mut listing = RemoteListing {
        dir: dir.to_string(),
        files: Vec::new(),
        ignore_applied: how == "git",
        stopped: false,
    };
    match how.as_str() {
        "file" => {
            let full = words.next().unwrap_or_default();
            let (parent, name) = full.rsplit_once('/').unwrap_or(("", full.as_str()));
            listing.dir = if parent.is_empty() {
                "/".into()
            } else {
                parent.into()
            };
            listing.files = vec![name.to_string()];
            // One named file: no ignore file applies to it.
            listing.ignore_applied = true;
            return Ok(listing);
        }
        "find" => {}
        "git" => {
            let mut tracked = true;
            let named: Vec<String> = words
                .filter_map(|word| {
                    if tracked && word == OTHERS {
                        tracked = false;
                        return None;
                    }
                    if tracked {
                        git_tracked(&word)
                    } else {
                        // A nested repository (or another folder git shows whole) is a folder:
                        // a search handed it would read files no rule was asked about.
                        (!word.ends_with('/')).then_some(word)
                    }
                })
                .collect();
            return Ok(finish_listing(listing, named, limit));
        }
        _ => {
            return Err(ToolError::Io(
                "the runtime did not list the files (it needs a POSIX shell with find)".into(),
            ));
        }
    }
    let files: Vec<String> = words
        .map(|word| word.strip_prefix("./").map_or(word.clone(), str::to_string))
        .collect();
    Ok(finish_listing(listing, files, limit))
}

/// The name of one `git ls-files -s` entry (`<mode> <object> <stage>\t<name>`), or `None` for
/// a submodule's gitlink (mode 160000: a folder of another repository), a symbolic link (mode
/// 120000: a search handed its name reads its target, which no rule was asked about), or a
/// malformed entry.
fn git_tracked(entry: &str) -> Option<String> {
    let (info, name) = entry.split_once('\t')?;
    let mut fields = info.split(' ');
    let mode = fields.next()?;
    let well_formed = mode.len() == 6
        && mode.bytes().all(|byte| byte.is_ascii_digit())
        && fields.next().is_some_and(|object| {
            !object.is_empty() && object.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        && fields.next().is_some_and(|stage| stage.len() == 1)
        && fields.next().is_none();
    let file = mode != "160000" && mode != "120000";
    (well_formed && file && !name.is_empty()).then(|| name.to_string())
}

/// `files` cut at `limit` and sorted the way a walk sorts them, as `listing`'s names.
fn finish_listing(
    mut listing: RemoteListing,
    mut files: Vec<String>,
    limit: usize,
) -> RemoteListing {
    if files.len() > limit {
        files.truncate(limit);
        listing.stopped = true;
    }
    files.sort_by(|left, right| path_order(left, right));
    // A name in a merge conflict is listed once for each stage.
    files.dedup();
    listing.files = files;
    listing
}

/// The files under `path` (a folder, or one file) in the runtime: inside a git work tree with
/// `git` present, what git lists (so `.gitignore` is honoured the way git does), else what
/// `find` lists, with `.git` left out; `include_ignored` always uses `find`. At most
/// [`MAX_VISITED`] are kept. Nothing is matched here.
pub(crate) async fn list_files(
    workspace: &Workspace,
    path: &str,
    include_ignored: bool,
) -> Result<RemoteListing, ToolError> {
    let remote = remote(workspace)?;
    let dir = workspace.resolve_remote(path, false)?;
    let tools = probe(workspace).await?;
    let script = list_script(&dir, include_ignored, tools, MAX_VISITED);
    let output = run(workspace, remote, &script, None, FILE_TIMEOUT).await?;
    if output.code == Some(3) {
        return Err(ToolError::Io(format!("{path}: no such folder")));
    }
    if !output.success() && output.stdout.is_empty() {
        return Err(failed(path, &output));
    }
    parse_listing(&dir, &output.stdout, MAX_VISITED)
}

/// The program that searches file contents in the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
    /// `rg --json`: Rust regex syntax, as the local tool.
    Rg,
    /// `grep -E`: the runtime's own dialect.
    Grep,
}

impl Engine {
    /// The engine the runtime has: `rg` first, else `grep`.
    pub(crate) fn of(tools: Tools) -> Option<Engine> {
        if tools.rg {
            Some(Engine::Rg)
        } else if tools.grep {
            Some(Engine::Grep)
        } else {
            None
        }
    }
}

/// Most bytes of file names one search command carries when the runtime has no `xargs -0`.
const ARGV_BYTES: usize = 100_000;

/// Most bytes of search output read from the runtime for one `grep` call, over all its
/// commands: enough for a full page of results in `rg --json`'s longer form.
pub(crate) const SEARCH_BYTES: usize = 16 * MAX_OUTPUT_CHARS;

/// The search program with its options, ending in `--` (the files follow). The pattern is one
/// quoted word after `-e`. At most `max_count` matching lines are printed for each file (no page
/// shows more), and `rg` searches only the files it is given, never into a folder.
fn engine_command(engine: Engine, query: &GrepQuery, context: usize, max_count: usize) -> String {
    let mut command = match engine {
        Engine::Rg => {
            format!("rg --json --no-config --max-depth 0 --max-filesize {MAX_GREP_FILE}")
        }
        Engine::Grep => "grep -n -H -I -E".to_string(),
    };
    command.push_str(&format!(" -m {}", max_count.max(1)));
    if query.case_insensitive {
        command.push_str(" -i");
    }
    if context > 0 {
        command.push_str(&format!(" -C {context}"));
    }
    command.push_str(&format!(" -e {} --", sh_quote(&query.pattern)));
    command
}

/// How one search runs: the engine, its options, and how the names reach it.
#[derive(Debug, Clone, Copy)]
struct SearchPlan<'a> {
    engine: Engine,
    query: &'a GrepQuery,
    context: usize,
    /// Most matching lines printed for each file.
    max_count: usize,
    /// The runtime has `xargs -0`: the names go on standard input.
    xargs0: bool,
}

/// The scripts that search `files` (names relative to `dir`), each with what goes to its
/// standard input: one script fed the NUL-separated names through `xargs -0`, or without it
/// scripts that carry the quoted names, each under [`ARGV_BYTES`]. `head_c` (the runtime's
/// `head -c`) cuts each script's output at that many bytes.
fn search_scripts(
    dir: &str,
    plan: SearchPlan<'_>,
    files: &[String],
    head_c: Option<usize>,
) -> Vec<(String, Option<Vec<u8>>)> {
    let command = engine_command(plan.engine, plan.query, plan.context, plan.max_count);
    let enter = format!("cd -- {} && ", sh_quote(dir));
    let cut = head_c
        .map(|bytes| format!(" | head -c {bytes}"))
        .unwrap_or_default();
    if plan.xargs0 {
        let mut names = Vec::new();
        for file in files {
            names.extend_from_slice(file.as_bytes());
            names.push(0);
        }
        return vec![(format!("{enter}xargs -0 {command}{cut}"), Some(names))];
    }
    let mut scripts = Vec::new();
    let mut words = String::new();
    for file in files {
        let word = sh_quote(file);
        if !words.is_empty() && words.len() + word.len() + 1 > ARGV_BYTES {
            scripts.push((format!("{enter}{command}{words}{cut}"), None));
            words.clear();
        }
        words.push(' ');
        words.push_str(&word);
    }
    if !words.is_empty() {
        scripts.push((format!("{enter}{command}{words}{cut}"), None));
    }
    scripts
}

/// What the search programs wrote, over every command that ran.
#[derive(Debug, Default)]
pub(crate) struct SearchOutput {
    pub stdout: String,
    pub stderr: String,
    /// The output reached [`SEARCH_BYTES`] and was cut there (at a line's end), or commands
    /// were left unrun: matches may be missing.
    pub truncated: bool,
}

impl SearchOutput {
    /// Adds what one command wrote, keeping at most `budget` bytes of standard output in all.
    fn add(&mut self, stdout: &[u8], stderr: &[u8], budget: usize) {
        let room = budget.saturating_sub(self.stdout.len());
        let mut kept = stdout;
        if stdout.len() > room {
            // Cut output may end inside a line: only whole lines are kept.
            let cut = &stdout[..room];
            kept = cut
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(&cut[..0], |end| &cut[..=end]);
            self.truncated = true;
        }
        self.stdout.push_str(&String::from_utf8_lossy(kept));
        self.stderr.push_str(&String::from_utf8_lossy(stderr));
    }
}

/// Searches `files` (names relative to `dir`, none empty) with `engine`, printing at most
/// `max_count` matching lines for each file and reading at most [`SEARCH_BYTES`] of output.
pub(crate) async fn search_files(
    workspace: &Workspace,
    dir: &str,
    engine: Engine,
    query: &GrepQuery,
    (context, max_count): (usize, usize),
    files: &[String],
) -> Result<SearchOutput, ToolError> {
    let remote = remote(workspace)?;
    let tools = probe(workspace).await?;
    let plan = SearchPlan {
        engine,
        query,
        context,
        max_count,
        xargs0: tools.xargs0,
    };
    let mut found = SearchOutput::default();
    // One byte past the limit, so output that fills it exactly is not taken as cut.
    let head_c = tools.head_c.then_some(SEARCH_BYTES + 1);
    for (script, stdin) in search_scripts(dir, plan, files, head_c) {
        if found.truncated || found.stdout.len() >= SEARCH_BYTES {
            found.truncated = true;
            break;
        }
        let output = run(workspace, remote, &script, stdin.as_deref(), FILE_TIMEOUT).await?;
        found.add(&output.stdout, &output.stderr, SEARCH_BYTES);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Tools {
        Tools {
            rg: true,
            grep: true,
            git: true,
            setsid: true,
            xargs0: true,
            head_z: true,
            head_c: true,
        }
    }

    fn plan(engine: Engine, query: &GrepQuery, xargs0: bool) -> SearchPlan<'_> {
        SearchPlan {
            engine,
            query,
            context: 0,
            max_count: 30,
            xargs0,
        }
    }

    #[test]
    fn a_probe_names_what_the_runtime_has() {
        let found = parse_probe("has rg\nhas git\nnoise\nhas xargs0\nhas head_c\n");
        assert_eq!(
            found,
            Tools {
                rg: true,
                git: true,
                xargs0: true,
                head_c: true,
                ..Tools::default()
            }
        );
        assert_eq!(Engine::of(found), Some(Engine::Rg));
        assert_eq!(
            Engine::of(Tools {
                grep: true,
                ..Tools::default()
            }),
            Some(Engine::Grep)
        );
        assert_eq!(Engine::of(Tools::default()), None);
    }

    #[test]
    fn names_with_spaces_and_newlines_survive_the_listing() {
        let listed = b"git\x00100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 0\ta b.txt\0\
                       100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 0\tnew\nline.rs\0\
                       others\0src/z.rs\0src/a.rs\0src.txt\0";
        let listing = parse_listing("/app", listed, 100).unwrap();
        assert!(listing.ignore_applied && !listing.stopped);
        // Name by name: everything in `src/` comes before `src.txt`.
        assert_eq!(
            listing.files,
            ["a b.txt", "new\nline.rs", "src/a.rs", "src/z.rs", "src.txt"]
        );
        let found = parse_listing("/app", b"find\0./x/y.rs\0./z.rs\0", 100).unwrap();
        assert!(!found.ignore_applied);
        assert_eq!(found.files, ["x/y.rs", "z.rs"]);
        let cut = parse_listing("/app", b"find\0./a\0./b\0./c\0", 2).unwrap();
        assert!(cut.stopped);
        assert_eq!(cut.files, ["a", "b"]);
        let one = parse_listing("/app", b"file\0/app/src/lib.rs\0", 100).unwrap();
        assert_eq!(
            (one.dir.as_str(), one.files),
            ("/app/src", vec!["lib.rs".to_string()])
        );
        assert!(parse_listing("/app", b"", 100).is_err());
    }

    #[test]
    fn git_listings_leave_out_submodules_symlinks_and_nested_repositories() {
        let listed = b"git\0\
            100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 0\tsrc/lib.rs\0\
            160000 4b825dc642cb6eb9a060e54bf8d69288fbee4904 0\tvendor/sub\0\
            120000 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 0\tlink\0\
            100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 1\tboth.rs\0\
            100644 e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 2\tboth.rs\0\
            others\0\
            nested/\0new.rs\0others\0";
        let listing = parse_listing("/app", listed, 100).unwrap();
        // The gitlink, the symlink (which could point at a denied file) and the nested
        // repository's folder are gone; a name in conflict is listed once; a later `others`
        // is a file's name.
        assert_eq!(listing.files, ["both.rs", "new.rs", "others", "src/lib.rs"]);
        assert_eq!(git_tracked("100644 abc 0\ta\tb"), Some("a\tb".into()));
        assert_eq!(git_tracked("100755 abc 0\trun.sh"), Some("run.sh".into()));
        assert_eq!(git_tracked("160000 abc 0\tsub"), None);
        assert_eq!(git_tracked("120000 abc 0\tlink-to-env"), None);
        assert_eq!(git_tracked("others"), None);
        assert_eq!(git_tracked("100644 xyz 0\tname"), None);
        assert_eq!(git_tracked("100644 abc 0 extra\tname"), None);
    }

    #[test]
    fn the_listing_script_picks_git_or_find_and_quotes_the_folder() {
        let script = list_script("/srv/it's here", false, tools(), 200_000);
        assert!(
            script.contains(
                "{ git ls-files -z -s; printf 'others\\0'; \
                 git ls-files -z -o --exclude-standard; } | head -z -n 200002"
            ),
            "{script}"
        );
        assert!(!script.contains(" -co "), "{script}");
        assert!(script.contains("find . -name .git -prune -o -type f -print0 | head -z -n 200001"));
        assert!(
            script.contains("cd -- '/srv/it'\\''s here' || exit 3"),
            "{script}"
        );
        assert!(!script.contains("'/srv/it's"), "{script}");
        let ignored = list_script("/app", true, tools(), 10);
        assert!(!ignored.contains("ls-files"), "{ignored}");
        let plain = list_script(
            "/app",
            false,
            Tools {
                git: false,
                head_z: false,
                ..tools()
            },
            10,
        );
        assert!(
            !plain.contains("ls-files") && !plain.contains("head"),
            "{plain}"
        );
    }

    #[test]
    fn a_hostile_pattern_and_names_stay_one_word_each() {
        let query = GrepQuery {
            pattern: "x'; touch /tmp/pwn; echo '$(id)`id`".into(),
            glob: None,
            case_insensitive: true,
            context: 2,
        };
        let command = engine_command(Engine::Rg, &query, 2, 30);
        assert!(
            command.starts_with(
                "rg --json --no-config --max-depth 0 --max-filesize 10485760 -m 30 -i -C 2 -e '"
            ),
            "{command}"
        );
        assert!(
            command.ends_with(r"x'\''; touch /tmp/pwn; echo '\''$(id)`id`' --"),
            "{command}"
        );
        let dash = GrepQuery {
            pattern: "-oProxyCommand=x".into(),
            ..query.clone()
        };
        let grep = engine_command(Engine::Grep, &dash, 0, 7);
        assert!(grep.starts_with("grep -n -H -I -E -m 7 "), "{grep}");
        assert!(grep.ends_with(" -e '-oProxyCommand=x' --"), "{grep}");
        let files = vec!["a'b".to_string(), "-rf".to_string(), "c\nd; id".to_string()];
        let argv = search_scripts("/d'ir", plan(Engine::Grep, &query, false), &files, None);
        assert_eq!(argv.len(), 1);
        assert!(argv[0].1.is_none());
        assert!(
            argv[0].0.starts_with("cd -- '/d'\\''ir' && grep "),
            "{}",
            argv[0].0
        );
        assert!(
            argv[0].0.ends_with(" -- 'a'\\''b' '-rf' 'c\nd; id'"),
            "{}",
            argv[0].0
        );
        let fed = search_scripts("/d", plan(Engine::Rg, &query, true), &files, None);
        assert_eq!(fed.len(), 1);
        assert!(fed[0].0.contains("&& xargs -0 rg "), "{}", fed[0].0);
        assert!(!fed[0].0.contains("a'b"), "names go on stdin: {}", fed[0].0);
        assert_eq!(fed[0].1.as_deref(), Some(&b"a'b\0-rf\0c\nd; id\0"[..]));
    }

    #[test]
    fn search_output_is_capped_in_the_runtime_and_here() {
        let query = GrepQuery {
            pattern: "x".into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        let files = vec!["a".to_string()];
        let fed = search_scripts("/d", plan(Engine::Rg, &query, true), &files, Some(99));
        assert!(fed[0].0.ends_with(" -- | head -c 99"), "{}", fed[0].0);
        let argv = search_scripts("/d", plan(Engine::Grep, &query, false), &files, Some(99));
        assert!(argv[0].0.ends_with(" -- 'a' | head -c 99"), "{}", argv[0].0);

        // Whatever the runtime sent, at most the budget is kept, cut at a line's end.
        let mut found = SearchOutput::default();
        found.add(b"one\ntwo\n", b"", 100);
        assert!(!found.truncated);
        found.add(b"three\nfour\nfive\n", b"warn\n", 20);
        assert!(found.truncated);
        assert_eq!(found.stdout, "one\ntwo\nthree\nfour\n");
        assert_eq!(found.stderr, "warn\n");
        // Output that fills the budget exactly is whole.
        let mut exact = SearchOutput::default();
        exact.add(b"12345\n", b"", 6);
        assert!(!exact.truncated);
        assert_eq!(exact.stdout, "12345\n");
    }

    #[test]
    fn many_names_are_split_into_commands_under_the_byte_limit() {
        let query = GrepQuery {
            pattern: "x".into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        let files: Vec<String> = (0..10_000).map(|n| format!("dir/file{n:05}.txt")).collect();
        let scripts = search_scripts("/d", plan(Engine::Grep, &query, false), &files, None);
        assert!(scripts.len() > 1);
        assert!(
            scripts
                .iter()
                .all(|(script, _)| script.len() < ARGV_BYTES + 200)
        );
        let words: usize = scripts
            .iter()
            .map(|(script, _)| script.matches("'dir/file").count())
            .sum();
        assert_eq!(words, files.len());
    }
}
