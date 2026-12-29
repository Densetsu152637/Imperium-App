//! Goal 1 of the resource caps plan: every place in the workspace that starts a process goes
//! through `imperium-limits`, or is on this list with its reason.
//!
//! Each entry pins how many production lines of a file name a process API, so a second spawn in
//! a file that already has one changes its count and fails the test just as a spawn in a new file
//! does. Code in a trailing `#[cfg(test)] mod`, and a module folder's `tests.rs` that its parent
//! declares as `#[cfg(test)] mod tests;`, is not production and is not counted. An entry
//! whose file has fewer lines than listed fails too, so the list cannot rot. Spawning through an
//! alias (`use std::process::Command as C`) is caught by the `Command as ` marker.
//!
//! What it cannot see: a process started through a path none of the markers name (a re-export, a
//! macro, a function that takes the command). Those need a reviewer; the markers cover every way
//! the workspace starts a process today.

use std::path::{Path, PathBuf};

/// Builds the command only: a unit (or a stage-owned launcher) starts it.
const BUILDS: &str = "builds the command or names the type; a cap unit starts it";
const PACK_FETCH: &str = "git fetch of a pack source that only the user asks for (`imperium pack check`, \
     or the daemon's user-only packs.check), with fixed guards and a timeout; not agent-driven";
const ONE_SHOT: &str = "one-shot daemon probe or opener with no tree to cap";
const USER: &str = "the user's own CLI, client or desktop process, not an agent-driven path";
const PROBE: &str = "test-helper binary, run only by tests";
const TEST_FIXTURE: &str =
    "file compiled only under #[cfg(test)]; builds throwaway git repos for tests";
const OWN_UNIT: &str = "starts its process in a unit of its own (job, cgroup or poll)";
const MODELS: &str = "local runtimes: 68/5";
const ELEVATED: &str = "runs the daemon's own executable under pkexec to install a runtime machine-wide: a one-shot the user approves at the polkit prompt, with no tree to cap";
const TEST_PROCESS: &str =
    "file compiled only under #[cfg(test)]; starts a stand-in process for tests";
const TERMINAL: &str = "terminal panes: 68/7";
const BROWSER: &str = "Unix uses the browser cap unit. Windows adopts the real suspended browser \
     into its job before resume; the suspended pipe-handle holder is never run";
const CONTAINER_CLIENT: &str = "a container runtime's client: the work runs in the container, \
     which has its own memory, CPU and pid caps and is removed however its command ends; a unit \
     would hold the client only. The image check and the removal are one-shots";
const KEEP_AWAKE: &str = "the system's own sleep inhibitor (caffeinate, systemd-inhibit) with \
     fixed arguments, not agent-driven; held while an agent works and killed on drop, so a unit \
     cap must not end it";

const ALLOWED: &[(&str, usize, &str)] = &[
    ("apps/desktop/src-tauri/src/browser.rs", 5, ONE_SHOT),
    ("apps/desktop/src-tauri/src/daemon.rs", 2, USER),
    ("apps/desktop/src-tauri/src/remote_servers/ssh.rs", 2, USER),
    ("apps/desktop/src-tauri/src/reveal.rs", 7, ONE_SHOT),
    // `stty`, for the keys of `imperium pet` in the user's own terminal.
    ("crates/imperium-cli/src/pet.rs", 1, USER),
    ("crates/imperium-cli/src/remote.rs", 4, USER),
    // `imperium update` asks each binary it just downloaded for `--version`.
    (
        "crates/imperium-cli/src/commands/update/install.rs",
        2,
        USER,
    ),
    ("crates/imperium-client/src/launch.rs", 3, USER),
    (
        "crates/imperium-core/src/autofix/git_fixture.rs",
        3,
        TEST_FIXTURE,
    ),
    (
        "crates/imperium-core/src/autofix/review/parent_folder_tests.rs",
        2,
        TEST_FIXTURE,
    ),
    ("crates/imperium-core/src/checkpoints.rs", 1, BUILDS),
    // `reg.exe`, for the Windows login entry.
    ("crates/imperium-config/src/autostart.rs", 3, ONE_SHOT),
    ("crates/imperium-core/src/cloud/mod.rs", 4, ONE_SHOT),
    // The type in the signature of the backend that refuses every command.
    ("crates/imperium-core/src/eval/throwaway.rs", 1, BUILDS),
    ("crates/imperium-core/src/extension_install.rs", 1, BUILDS),
    ("crates/imperium-core/src/files/open.rs", 1, ONE_SHOT),
    ("crates/imperium-core/src/lang/launch.rs", 1, BUILDS),
    ("crates/imperium-core/src/lang/mod.rs", 1, BUILDS),
    // Git in the memory history: `safe_git` runs it.
    ("crates/imperium-core/src/memory_history.rs", 1, BUILDS),
    // `ioreg` and `xprintidle`, asking how long the user has been idle.
    ("crates/imperium-core/src/pool/activity.rs", 2, ONE_SHOT),
    (
        "crates/imperium-core/src/pool/isolation.rs",
        4,
        CONTAINER_CLIENT,
    ),
    ("crates/imperium-core/src/pool/result.rs", 1, BUILDS),
    (
        "crates/imperium-core/src/llama_runtime/update.rs",
        1,
        MODELS,
    ),
    ("crates/imperium-core/src/local_search/mod.rs", 2, BUILDS),
    ("crates/imperium-core/src/local_search/port.rs", 1, BUILDS),
    ("crates/imperium-core/src/plugin_records.rs", 1, ONE_SHOT),
    (
        "crates/imperium-core/src/rpc/caller_key_tests.rs",
        2,
        TEST_PROCESS,
    ),
    ("crates/imperium-core/src/review/publish.rs", 3, BUILDS),
    ("crates/imperium-core/src/safe_git.rs", 2, BUILDS),
    ("crates/imperium-core/src/state/workspaces.rs", 4, ONE_SHOT),
    ("crates/imperium-core/src/writers.rs", 1, BUILDS),
    ("crates/imperium-github/src/git.rs", 2, BUILDS),
    ("crates/imperium-github/src/lib.rs", 1, BUILDS),
    ("crates/imperium-github/src/secret.rs", 1, BUILDS),
    ("crates/imperium-ipc/src/inherited_fds.rs", 3, BUILDS),
    ("crates/imperium-ipc/src/keep_awake.rs", 2, KEEP_AWAKE),
    ("crates/imperium-ipc/src/landlock_exec.rs", 2, BUILDS),
    (
        "crates/imperium-ipc/src/windows/confine/spawn.rs",
        3,
        OWN_UNIT,
    ),
    ("crates/imperium-local/src/caps.rs", 5, OWN_UNIT),
    ("crates/imperium-local/src/cursus_runtime.rs", 1, MODELS),
    ("crates/imperium-local/src/gpu.rs", 2, ONE_SHOT),
    ("crates/imperium-local/src/gpu_profile.rs", 2, ONE_SHOT),
    ("crates/imperium-local/src/hardware.rs", 2, ONE_SHOT),
    ("crates/imperium-local/src/process.rs", 1, MODELS),
    ("crates/imperium-local/src/process/server.rs", 6, MODELS),
    ("crates/imperium-local/src/runtime_check.rs", 1, MODELS),
    ("crates/imperium-local/src/searxng_env/runner.rs", 1, MODELS),
    ("crates/imperium-local/src/searxng_env/smoke.rs", 7, MODELS),
    (
        "crates/imperium-local/src/runtime_shared/elevate.rs",
        1,
        ELEVATED,
    ),
    ("crates/imperium-local/src/vllm_env/runner.rs", 3, MODELS),
    ("crates/imperium-local/src/wsl.rs", 3, MODELS),
    ("crates/imperium-mcp/src/servers/spawn.rs", 2, BUILDS),
    // `cmd /c mklink /J` makes the real junction the auto-mode screen's tests check against.
    ("crates/imperium-pty/src/launch.rs", 2, TERMINAL),
    ("crates/imperium-pty/src/supervisor.rs", 3, TERMINAL),
    ("crates/imperium-pty/src/terminate.rs", 1, TERMINAL),
    ("crates/imperium-sandbox/src/backend.rs", 1, BUILDS),
    ("crates/imperium-sandbox/src/container.rs", 1, BUILDS),
    ("crates/imperium-sandbox/src/exec.rs", 2, BUILDS),
    ("crates/imperium-sandbox/src/linux.rs", 3, BUILDS),
    ("crates/imperium-sandbox/src/macos.rs", 2, BUILDS),
    ("crates/imperium-sandbox/src/windows.rs", 3, BUILDS),
    (
        "crates/imperium-script-worker/src/bin/confinement_probe.rs",
        1,
        PROBE,
    ),
    (
        "crates/imperium-script-worker/src/bin/windows_probe.rs",
        3,
        PROBE,
    ),
    ("crates/imperium-script/src/process.rs", 2, OWN_UNIT),
    ("crates/imperium-script/src/windows/launch.rs", 2, OWN_UNIT),
    ("crates/imperium-tools/src/caps.rs", 1, BUILDS),
    ("crates/imperium-tools/src/caps/groups.rs", 3, BUILDS),
    ("crates/imperium-tools/src/cas.rs", 1, BUILDS),
    ("crates/imperium-tools/src/confine/linux.rs", 1, BUILDS),
    ("crates/imperium-tools/src/confine/macos.rs", 1, BUILDS),
    ("crates/imperium-tools/src/confine/mod.rs", 2, BUILDS),
    ("crates/imperium-tools/src/exec.rs", 5, BUILDS),
    ("crates/imperium-tools/src/internal.rs", 6, BUILDS),
    ("crates/imperium-tools/src/os_probe.rs", 2, ONE_SHOT),
    ("crates/imperium-tools/src/processes.rs", 1, BUILDS),
    ("crates/imperium-tools/src/runtime.rs", 2, BUILDS),
    ("crates/imperium-tools/src/sandbox.rs", 5, BUILDS),
    ("crates/imperium-tools/src/sandbox_landlock.rs", 5, BUILDS),
    ("crates/imperium-web/src/download.rs", 1, ONE_SHOT),
    ("crates/imperium-web/src/launch.rs", 4, BROWSER),
    (
        "crates/imperium-workflow/src/update/fetch.rs",
        1,
        PACK_FETCH,
    ),
];

const MARKERS: &[&str] = &[
    "Command::new",
    "Command::from",
    "process::Command",
    "Command as ",
    "tokio::process",
    "CreateProcess",
    "spawn_command",
    "openpty",
];

/// The part of `text` that is not a trailing `#[cfg(test)] mod name { .. }`.
fn production(text: &str) -> &str {
    const CFG: &str = "#[cfg(test)]";
    let mut from = 0;
    while let Some(at) = text[from..].find(CFG) {
        let start = from + at;
        if let Some(rest) = text[start + CFG.len()..].trim_start().strip_prefix("mod ") {
            let name = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            // `mod name;` is a file of its own, which the walk visits; only `mod name {` ends it.
            if !rest[name..].trim_start().starts_with(';') {
                return &text[..start];
            }
        }
        from = start + CFG.len();
    }
    text
}

/// How many production lines of `text` name a process API (comments do not count).
fn hits(text: &str) -> usize {
    production(text)
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .filter(|line| MARKERS.iter().any(|marker| line.contains(marker)))
        .count()
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") && !is_test_module_file(&path) {
            out.push(path);
        }
    }
}

/// Whether `path` is a `tests.rs` that its parent module declares as `#[cfg(test)] mod tests;`,
/// which makes it test code like a trailing test module. Any other `tests.rs` is production.
fn is_test_module_file(path: &Path) -> bool {
    if path.file_name().is_none_or(|name| name != "tests.rs") {
        return false;
    }
    let Some(folder) = path.parent() else {
        return false;
    };
    let parents = [folder.with_extension("rs"), folder.join("mod.rs")];
    parents
        .iter()
        .filter_map(|parent| std::fs::read_to_string(parent).ok())
        .any(|text| declares_gated_tests(&text))
}

/// Whether `text` has `#[cfg(test)]` directly before `mod tests;` (any visibility).
fn declares_gated_tests(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines.windows(2).any(|pair| {
        pair[0] == "#[cfg(test)]"
            && pair[1]
                .strip_prefix("pub(crate) ")
                .or_else(|| pair[1].strip_prefix("pub(super) "))
                .unwrap_or(pair[1])
                == "mod tests;"
    })
}

/// The files of the workspace that start processes, with their counts.
fn found() -> Vec<(String, usize)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    sources(&root.join("apps/desktop/src-tauri/src"), &mut files);
    if let Ok(crates) = std::fs::read_dir(root.join("crates")) {
        for krate in crates.flatten() {
            if krate.file_name() != "imperium-limits" {
                sources(&krate.path().join("src"), &mut files);
            }
        }
    }
    let mut found = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let count = hits(&text);
        if count > 0 {
            let relative = file
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            found.push((relative, count));
        }
    }
    found.sort();
    found
}

#[test]
fn every_spawn_site_is_in_a_unit_or_listed_with_its_reason() {
    let found = found();
    let changed: Vec<String> = found
        .iter()
        .filter_map(
            |(path, count)| match ALLOWED.iter().find(|(listed, _, _)| listed == path) {
                Some((_, pinned, _)) if pinned == count => None,
                Some((_, pinned, _)) => Some(format!("{path}: {count} lines, listed {pinned}")),
                None => Some(format!("{path}: {count} lines, not listed")),
            },
        )
        .collect();
    assert!(
        changed.is_empty(),
        "a process is started outside imperium-limits, or a listed file started another: \
         {changed:?}. Start it in a unit (imperium_tools::run_capped, start_supervised or \
         internal::output), or list it here with its reason and its new count"
    );
    let stale: Vec<_> = ALLOWED
        .iter()
        .filter(|(listed, _, _)| !found.iter().any(|(path, _)| path == listed))
        .map(|(listed, _, _)| listed)
        .collect();
    assert!(
        stale.is_empty(),
        "no longer a spawn site, drop from the list: {stale:?}"
    );
}

#[test]
fn a_new_spawn_in_a_listed_file_is_counted() {
    let listed = "use std::process::Command;\nfn run() { Command::new(\"git\"); }\n";
    let before = hits(listed);
    let after = hits(&format!("{listed}fn more() {{ Command::new(\"gh\"); }}\n"));
    assert_eq!(after, before + 1);
}

#[test]
fn an_aliased_command_is_a_spawn_site() {
    assert_eq!(
        hits("use std::process::{Command as C};\nfn f() { C::new(\"git\"); }\n"),
        1
    );
    assert_eq!(hits("use tokio::process::{self, Child};\n"), 1);
}

#[test]
fn spawns_in_the_trailing_test_module_and_comments_are_not_production() {
    let text = "fn real() {}\n// Command::new in a comment\n#[cfg(test)]\nmod tests {\n    fn t() { std::process::Command::new(\"git\"); }\n}\n";
    assert_eq!(hits(text), 0);
    // A file module declared for tests is not a cut: what follows is still production.
    assert_eq!(
        hits("#[cfg(test)]\nmod tests;\nfn f() { Command::new(\"x\"); }\n"),
        1
    );
}

#[test]
fn a_tests_file_is_skipped_only_when_its_module_gates_it_with_cfg_test() {
    let root = std::env::temp_dir().join(format!("imperium-spawn-sites-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for (module, declaration) in [
        (
            "gated",
            "#[cfg(test)]
mod tests;
",
        ),
        (
            "ungated",
            "mod tests;
",
        ),
    ] {
        std::fs::create_dir_all(root.join(module)).unwrap();
        std::fs::write(root.join(format!("{module}.rs")), declaration).unwrap();
        std::fs::write(
            root.join(module).join("tests.rs"),
            "fn f() { Command::new(\"git\"); }
",
        )
        .unwrap();
    }
    let mut files = Vec::new();
    sources(&root, &mut files);
    let names: Vec<String> = files
        .iter()
        .map(|file| {
            file.strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    let _ = std::fs::remove_dir_all(&root);
    assert!(!names.contains(&"gated/tests.rs".to_string()), "{names:?}");
    assert!(names.contains(&"ungated/tests.rs".to_string()), "{names:?}");
}

/// The review record in docs/05 names every entry with its class or its reason for no cap.
#[test]
fn every_listed_site_is_in_the_review_record() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/05-tools-and-isolation.md");
    let text = std::fs::read_to_string(docs).unwrap();
    let missing: Vec<&str> = ALLOWED
        .iter()
        .map(|(path, _, _)| *path)
        .filter(|path| !text.contains(&format!("| `{path}` |")))
        .collect();
    assert!(missing.is_empty(), "not in the review record: {missing:?}");
}
