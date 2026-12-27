//! A workspace without host processes (an evaluation session's) starts no process on this machine: commands, background commands and a remote
//! runtime's client are refused before anything is built, in every copy of the workspace. And
//! every place this crate starts a process is listed here, so a new one cannot be added without
//! saying how it keeps to that.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_tools::runtime::RunFuture;
use imperium_tools::{
    Invocation, NO_HOST_PROCESSES_REASON, ProcessSpec, Remote, RunOutput, Runner, ToolError,
    Workspace, no_host_processes_message,
};

/// What starts a process, compared with all whitespace removed so a call split across lines
/// still counts. `Command::new(` also counts under any name a `use ... Command as Name` gives it.
const PROCESS_CALLS: [&str; 4] = ["Command::new(", ".spawn()", "CreateProcess", "posix_spawn"];

/// Counted in this crate too, where they only follow a `Command` (elsewhere `.status()` is
/// mostly an HTTP response's, and a `Command::new(` is counted before them anyway).
const RUN_CALLS: [&str; 2] = [".status()", ".output()"];

/// Every place in this crate, outside tests, that starts a process (or builds one to start):
/// the file under `src/`, the call, how often it appears there, and how it keeps to a workspace
/// without host processes. A change to this list is a change to what may run on the host: add
/// the check (or the reason it needs none) before adding the line.
const SPAWN_POINTS: &[(&str, &str, usize, &str)] = &[
    (
        "caps/admission.rs",
        ".spawn()",
        2,
        "Capped::spawn, the one start of every command (plain, or in its cap unit): reached only \
         from run_command and Processes::start, which check the flag first and build through \
         Sandbox::workspace_command, from ProcessRunner (below), and from the daemon's own \
         scheduler, which is no workspace's",
    ),
    (
        "caps/groups.rs",
        "Command::new(",
        3,
        "quietly() (`rm -f` of a container by the ID its own run wrote, or taskkill and kill of \
         a background command, which only stop what already started), the container runtime's \
         read-only `info` probe and the `stats` poll of a container this run started: \
         container_run is reached only from run_command and Processes::start after the flag \
         check",
    ),
    ("caps/groups.rs", ".status()", 1, "quietly(), as above"),
    (
        "caps/groups.rs",
        ".output()",
        2,
        "the `info` probe and the `stats` poll, as above",
    ),
    (
        "confine/linux.rs",
        "Command::new(",
        1,
        "run_probe: the availability probe runs `bwrap -- /usr/bin/true` (imperium_sandbox::output_within, which stops it after ten seconds) with an empty environment and no workspace; it is reached only from confine::available, which no workspace path calls yet",
    ),
    (
        "confine/macos.rs",
        "Command::new(",
        1,
        "run_probe: the availability probe runs `sandbox-exec` on `/usr/bin/true` (through output_within, as above) under a deny-network profile with an empty environment and no workspace; reached only from confine::available",
    ),
    (
        "confine/mod.rs",
        "Command::new(",
        1,
        "Launch::into_command builds the confined command and starts nothing; started by cas.rs (run_capped, a fixed program confined to the calculator's environment), which the daemon offers neither in an evaluation session (the only workspace without host processes) nor on a remote machine",
    ),
    (
        "os_probe.rs",
        "Command::new(",
        2,
        "probe (Linux, macOS; one per OS): the default tier's probe runs the sandbox program at its fixed path (`bwrap ... true`, `sandbox-exec ... /usr/bin/true`), through output_within as above, with an empty environment in `/` and no workspace; reached only from probe_os_tier, which the daemon calls once at start before any session",
    ),
    (
        "exec.rs",
        "Command::new(",
        4,
        "shell(): builds `cmd /C` or `sh -c` for a tier or a daemon helper; tool calls reach it \
         only through Sandbox::workspace_command, which checks the flag. The default tier's \
         Landlock probe (sandbox_landlock::probe) runs `sh -c true` with it, confined and with no \
         workspace, once at the daemon's start. program(): an argument \
         list with no shell, called only by the daemon's hook runner (imperium-extensions \
         hooks.rs) for a hook the user configured or approved; no tool call reaches it",
    ),
    (
        "files/tests.rs",
        ".output()",
        1,
        "test-only: the unit tests make a directory junction with `cmd /C mklink /J` on Windows (the module was split out of files.rs, so the scan counts it as production); no tool call reaches it",
    ),
    (
        "files/tests.rs",
        "Command::new(",
        1,
        "test-only: the unit tests make a directory junction with `cmd /C mklink /J` on Windows (the module was split out of files.rs, so the scan counts it as production); no tool call reaches it",
    ),
    (
        "runtime.rs",
        "Command::new(",
        1,
        "client_command, the one place ProcessRunner builds a remote runtime's client, started \
         by caps::run_capped (a call) or caps::Capped::spawn (a background command): a workspace \
         reaches those only through remote_files, whose remote() checks the flag before the \
         runner is asked, and Processes::start_remote, which checks it before anything is \
         built; the daemon's own runtime checks also call it, and those belong to no workspace",
    ),
    (
        "internal.rs",
        "Command::new(",
        1,
        "output_in_unit (called by output_blocking), whose placeholder command is left behind \
         when mem::replace moves the real one into run_capped: the placeholder is never started, \
         no tool call reaches it, only the daemon's callers, which are not made for a workspace",
    ),
    (
        "internal.rs",
        ".output()",
        1,
        "the daemon's own helpers (git, gh, extension installs) when no cap unit is available: \
            no tool call reaches it, only the daemon's callers, which are not made for a workspace",
    ),
    (
        "runtime.rs",
        ".spawn()",
        1,
        "ProcessRunner::run_blocking, the short call that stops a remote command's process \
         group: it acts only on a command Processes::start_remote or remote_files::foreground \
         already started (after the flag check), runs the client built by client_command, and is not made for \
         anything else",
    ),
    (
        "sandbox.rs",
        "Command::new(",
        3,
        "the container, bubblewrap and Seatbelt builders of a tier: tool calls reach them only \
         through Sandbox::workspace_command, which checks the flag",
    ),
];

/// The other code an evaluation session runs: the engine, the web tools and the evaluation
/// module itself (paths under `crates/`).
const SESSION_SOURCES: [&str; 5] = [
    "imperium-engine/src",
    "imperium-web/src",
    "imperium-core/src/eval.rs",
    "imperium-core/src/eval",
    "imperium-core/src/state/eval.rs",
];

/// Every place in [`SESSION_SOURCES`], outside top-level test modules, that starts a process,
/// and why an evaluation session never reaches it.
const SESSION_SPAWN_POINTS: &[(&str, &str, usize, &str)] = &[
    (
        "imperium-web/src/download.rs",
        "Command::new(",
        1,
        "macOS `xattr` on a file the daemon downloaded; an evaluation session's web tools have \
         no downloads (`downloads: None` in imperium-core's eval.rs)",
    ),
    (
        "imperium-web/src/launch.rs",
        "Command::new(",
        2,
        "the browser launch, and a probe in its nested Windows test module; an evaluation \
         session's web tools have no browser (`browser: None` in imperium-core's eval.rs)",
    ),
    ("imperium-web/src/launch.rs", ".spawn()", 1, "as above"),
    (
        "imperium-web/src/launch.rs",
        "CreateProcess",
        3,
        "the Windows browser launch, as above",
    ),
];

/// `text` without its top-level test module, its comment lines and all whitespace.
fn production_code(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let code = match text.find("\n#[cfg(test)]\nmod tests") {
        Some(at) => &text[..at],
        None => text.as_str(),
    };
    code.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|character| !character.is_whitespace())
        .collect()
}

/// How often each of `calls` (and `Name::new(` for each `Command as Name`) appears in `code`.
fn count_calls(code: &str, calls: &[&str]) -> Vec<(String, usize)> {
    let mut calls: Vec<String> = calls.iter().map(|call| (*call).to_string()).collect();
    let mut rest = code;
    while let Some(at) = rest.find("Commandas") {
        rest = &rest[at + "Commandas".len()..];
        let alias: String = rest
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        let call = format!("{alias}::new(");
        if !alias.is_empty() && !calls.contains(&call) {
            calls.push(call);
        }
    }
    calls
        .into_iter()
        .filter_map(|call| {
            let count = code.matches(call.as_str()).count();
            (count > 0).then_some((call, count))
        })
        .collect()
}

/// The Rust files at `path` (a file or a folder, recursively).
fn source_files(path: &Path, found: &mut Vec<std::path::PathBuf>) {
    if path.is_file() {
        found.push(path.to_path_buf());
        return;
    }
    for entry in std::fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            source_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

/// Each call found in the files at `roots` (under `base`), named relative to `base`.
fn scan(base: &Path, roots: &[&str], calls: &[&str]) -> Vec<(String, String, usize)> {
    let mut files = Vec::new();
    for root in roots {
        let path = base.join(root);
        assert!(path.exists(), "{} is gone: update the list", path.display());
        source_files(&path, &mut files);
    }
    assert!(!files.is_empty(), "no source under {}", base.display());
    let mut found = Vec::new();
    for file in files {
        let name = file
            .strip_prefix(base)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let code = production_code(&std::fs::read_to_string(&file).unwrap());
        for (call, count) in count_calls(&code, calls) {
            found.push((name.clone(), call, count));
        }
    }
    found.sort();
    found
}

fn listed(points: &[(&str, &str, usize, &str)]) -> Vec<(String, String, usize)> {
    let mut listed: Vec<(String, String, usize)> = points
        .iter()
        .map(|(file, call, count, _)| ((*file).to_string(), (*call).to_string(), *count))
        .collect();
    listed.sort();
    listed
}

#[test]
fn every_spawn_point_is_listed_with_how_it_keeps_off_the_host() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let calls: Vec<&str> = PROCESS_CALLS.iter().chain(&RUN_CALLS).copied().collect();
    assert_eq!(
        scan(&src, &["."], &calls)
            .into_iter()
            .map(|(file, call, count)| (file.trim_start_matches("./").to_string(), call, count))
            .collect::<Vec<_>>(),
        listed(SPAWN_POINTS),
        "a place that starts a process was added, moved or removed: make it refuse a workspace \
         without host processes (Workspace::check_host_processes) and update SPAWN_POINTS"
    );
}

#[test]
fn the_rest_of_an_evaluation_sessions_code_starts_only_the_listed_processes() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    assert_eq!(
        scan(&crates, &SESSION_SOURCES, &PROCESS_CALLS),
        listed(SESSION_SPAWN_POINTS),
        "the engine, the web tools or the evaluation module start a process somewhere new: make \
         sure an evaluation session cannot reach it (or refuses it) and update \
         SESSION_SPAWN_POINTS"
    );
}

#[test]
fn split_calls_and_aliases_are_counted() {
    let code = production_code(
        "use std::process::Command as Run;\nlet c = Run\n    ::new(\"x\");\nc\n  .spawn\n  ();\n\
         // Command::new(\"in a comment\")\n",
    );
    assert_eq!(
        count_calls(&code, &PROCESS_CALLS),
        [(".spawn()".to_string(), 1), ("Run::new(".to_string(), 1)]
    );
}

/// Records every process it is asked to run.
#[derive(Debug, Default)]
struct Fake {
    calls: Mutex<Vec<ProcessSpec>>,
}

impl Runner for Fake {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        _stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        self.calls.lock().unwrap().push(spec.clone());
        Box::pin(async move {
            Ok(RunOutput {
                code: Some(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        })
    }
}

async fn call(workspace: &Workspace, name: &str, arguments: &str) -> Result<String, ToolError> {
    Invocation::parse(name, arguments)
        .unwrap()
        .execute(workspace)
        .await
}

fn assert_refused(result: Result<String, ToolError>) {
    match result {
        Err(ToolError::Io(message)) => {
            assert_eq!(message, no_host_processes_message());
            assert!(message.contains(NO_HOST_PROCESSES_REASON), "{message}");
        }
        other => panic!("expected the refusal, got {other:?}"),
    }
}

const WRITE_MARKER: &str = r#"{"command":"echo x > marker"}"#;

#[tokio::test]
async fn a_command_is_refused_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap().without_host_processes();
    assert!(!workspace.host_processes_allowed());
    assert_refused(call(&workspace, "run_command", WRITE_MARKER).await);
    assert!(!dir.path().join("marker").exists());
    // Without the flag the same call runs, so the refusal is the flag's.
    let plain = Workspace::new(dir.path()).unwrap();
    assert!(plain.host_processes_allowed());
    call(&plain, "run_command", WRITE_MARKER).await.unwrap();
    assert!(dir.path().join("marker").exists());
}

#[tokio::test]
async fn every_tier_refuses_before_its_process_is_built() {
    let dir = tempfile::tempdir().unwrap();
    for sandbox in [
        imperium_tools::Sandbox::Os { network: false },
        imperium_tools::Sandbox::Container {
            runtime: "docker".into(),
            image: "ubuntu:24.04".into(),
            network: false,
        },
    ] {
        let workspace = Workspace::new(dir.path())
            .unwrap()
            .with_sandbox(sandbox)
            .without_host_processes();
        assert_refused(call(&workspace, "run_command", WRITE_MARKER).await);
    }
    assert!(!dir.path().join("marker").exists());
}

#[tokio::test]
async fn a_background_command_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap().without_host_processes();
    assert_refused(
        call(
            &workspace,
            "run_command",
            r#"{"command":"echo x > marker","background":true}"#,
        )
        .await,
    );
    match workspace.processes().start(&workspace, "echo x > marker") {
        Err(ToolError::Io(message)) => assert_eq!(message, no_host_processes_message()),
        other => panic!("expected the refusal, got {other:?}"),
    }
    assert_eq!(workspace.processes().running(), 0);
    assert!(!dir.path().join("marker").exists());
}

#[tokio::test]
async fn every_copy_of_the_workspace_keeps_the_flag() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap().without_host_processes();
    // A subagent's workspace on other folders, and one for another agent.
    let moved = workspace.with_roots(&[other.path()]).unwrap();
    let owned = workspace.with_owner("t1");
    for copy in [&moved, &owned, &workspace.clone()] {
        assert!(!copy.host_processes_allowed());
        assert_refused(call(copy, "run_command", WRITE_MARKER).await);
    }
    assert!(!other.path().join("marker").exists());
}

#[tokio::test]
async fn a_remote_runtime_is_never_asked_to_start_its_client() {
    let fake = Arc::new(Fake::default());
    let workspace = Workspace::remote(
        Remote::Wsl {
            distro: "Ubuntu".into(),
        },
        &["/home/me/app".into()],
        fake.clone(),
    )
    .unwrap()
    .without_host_processes();
    assert_refused(call(&workspace, "run_command", r#"{"command":"cargo test"}"#).await);
    // The search tools and a background command reach the runtime the same way.
    assert_refused(call(&workspace, "glob", r#"{"pattern":"*.rs"}"#).await);
    assert_refused(call(&workspace, "grep", r#"{"pattern":"main"}"#).await);
    assert_refused(
        call(
            &workspace,
            "run_command",
            r#"{"command":"cargo watch","background":true}"#,
        )
        .await,
    );
    assert_eq!(workspace.processes().running(), 0);
    assert_refused(call(&workspace, "read_file", r#"{"path":"src/main.rs"}"#).await);
    assert_refused(
        call(
            &workspace,
            "write_file",
            r#"{"path":"notes.txt","content":"hi"}"#,
        )
        .await,
    );
    assert!(fake.calls.lock().unwrap().is_empty());
}
