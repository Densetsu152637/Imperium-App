use std::time::Duration;

use tokio::process::Command;

use crate::{Sandbox, ToolError, Workspace, caps};

/// Longest stdout or stderr returned to the model, in characters; the tail is kept.
const MAX_STREAM_CHARS: usize = 30_000;
pub(crate) const DEFAULT_TIMEOUT_S: u64 = 120;

/// Set (to `1`) in the environment of every shell the daemon starts for a tool call or a hook,
/// and inherited by what that shell starts. The daemon reads it from a connecting process to
/// tell a command an agent ran from a person's own terminal (`imperium-core`'s peer check); it is
/// a mark, not a secret.
pub const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// A command line run through the platform shell: `sh -c`, or `cmd /C` on Windows, where the
/// line is passed verbatim because cmd does not understand the quoting other programs expect.
pub fn shell(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut process = Command::new("cmd");
        process.arg("/C").raw_arg(command).env(SPAWNED_MARK, "1");
        imperium_ipc::close_inherited_on_exec(process.as_std_mut());
        process
    }
    #[cfg(not(windows))]
    {
        let mut process = Command::new("sh");
        process.arg("-c").arg(command).env(SPAWNED_MARK, "1");
        // Only 0, 1 and 2 reach the command: not a descriptor another thread has not yet
        // marked close-on-exec, such as a terminal pane's pseudo terminal while it opens.
        imperium_ipc::close_inherited_on_exec(process.as_std_mut());
        process
    }
}

/// A program started directly with its arguments, with no shell between: each argument reaches
/// it as one argument, whatever characters it holds. Marked and descriptor-limited like
/// [`shell`].
pub fn program(program: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    let resolved = resolve_in(
        program,
        &std::env::var_os("PATH").unwrap_or_default(),
        &std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()),
    );
    #[cfg(not(windows))]
    let resolved: Option<std::path::PathBuf> = None;
    let mut process = match resolved {
        Some(path) => Command::new(path),
        None => Command::new(program),
    };
    process.args(args).env(SPAWNED_MARK, "1");
    imperium_ipc::close_inherited_on_exec(process.as_std_mut());
    process
}

/// On Windows a program named without an extension (`npx`) is found through `PATHEXT` the way
/// the shell finds it (`npx.cmd`), which `CreateProcess` alone does not do. `None` when the name
/// has an extension or a folder part, or no `PATH` folder holds a match; the caller then starts
/// the name as given.
#[cfg(any(windows, test))]
fn resolve_in(program: &str, path: &std::ffi::OsStr, pathext: &str) -> Option<std::path::PathBuf> {
    let name = std::path::Path::new(program);
    if name.extension().is_some() || name.components().count() != 1 {
        return None;
    }
    let extensions: Vec<&str> = pathext.split(';').filter(|ext| !ext.is_empty()).collect();
    for dir in std::env::split_paths(path) {
        for ext in &extensions {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Runs a shell command in the workspace root under the workspace's isolation tier (`cmd /C`
/// on Windows, `sh -c` elsewhere, or inside the OS sandbox or container).
///
/// The command runs in a cap unit when the daemon has caps for commands: a cap that stops it is
/// told to the agent in the result, and on timeout the whole tree is stopped. Processes it left
/// running stay in the unit, still capped, until the session ends.
pub(crate) async fn run_command(
    workspace: &Workspace,
    command: &str,
    timeout: Duration,
) -> Result<String, ToolError> {
    // A workspace without host processes runs commands only in its throwaway sandbox, and none
    // at all in a remote runtime (its client is a process on this machine).
    crate::sandbox::check_commands(workspace)?;
    crate::control_text::check_command(workspace, command)?;
    if workspace.runtime().is_some() {
        if workspace.is_read_only() {
            return Err(ToolError::Io(
                "this session's folders are a read-only mount, and a command in a remote runtime \
                 cannot be kept from writing there, so commands are refused"
                    .into(),
            ));
        }
        let output = crate::remote_files::foreground(workspace, command, timeout).await?;
        let status = match output.code {
            Some(code) => format!("exit code {code}"),
            None => "terminated by a signal".into(),
        };
        return Ok(format!(
            "{status}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            tail(&String::from_utf8_lossy(&output.stdout)),
            tail(&String::from_utf8_lossy(&output.stderr)),
        ));
    }
    // Language servers that could run what the command changes are stopped until it ends.
    let _hooked = crate::project_hooks::command(&workspace.command_roots());
    let scope = workspace.cap_scope();
    // The container tier's memory is the container's own, not the unit's: its caps become
    // `run` flags and are counted against the session while it runs, and the run's ID file
    // lets it be removed whenever its client does not end on its own.
    let container = match workspace.sandbox() {
        Sandbox::Container { runtime, .. } => Some(caps::container_run(
            runtime,
            scope,
            workspace.owner(),
            command,
        )?),
        _ => None,
    };
    let flags = container.as_ref().map_or(&[][..], |run| &run.flags[..]);
    let unenforced = container.as_ref().is_some_and(|run| run.unenforced);
    let (process, confinement) = Sandbox::workspace_command(workspace, command, None, flags)?;
    let spec = caps::RunSpec::for_sandbox(
        workspace.sandbox(),
        confinement.as_ref(),
        command,
        scope,
        workspace.owner(),
    )?;
    // Counted while it runs, so ending a throwaway sandbox halts it first.
    let foreground = workspace.processes().foreground();
    let output = caps::run_with(
        process,
        spec,
        None,
        timeout,
        container.map(|run| run.guard),
        Some(&foreground),
    )
    .await?;
    drop(foreground);
    if let Some(lingering) = output.lingering {
        // What is left may still change the project: watched as a background command is.
        let watched = crate::project_hooks::background(&workspace.command_roots());
        let left = lingering.clone();
        tokio::spawn(async move {
            while left.alive() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            drop(watched);
        });
        workspace.processes().keep(lingering);
    }
    let status = match (&output.limited, output.code) {
        (Some(limited), _) => format!("stopped: {limited}"),
        (None, Some(code)) => format!("exit code {code}"),
        (None, None) => "terminated by a signal".into(),
    };
    let mut text = format!(
        "{status}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        tail(&String::from_utf8_lossy(&output.stdout)),
        tail(&String::from_utf8_lossy(&output.stderr)),
    );
    if !output.leftovers.is_empty() {
        text.push_str(&lingering_text(&output.leftovers));
    }
    if unenforced {
        text.push_str(
            "\nlimits not enforced by the container runtime (it cannot apply --memory and \
             --pids-limit here); the container was watched instead.",
        );
    }
    Ok(text)
}

/// The line about what a foreground command left running: how many, and their names.
fn lingering_text(names: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut shown: Vec<&str> = names.iter().take(SHOWN).map(String::as_str).collect();
    if names.len() > SHOWN {
        shown.push("...");
    }
    format!(
        "\n{} process(es) it started are still running: {}. They stay under the command \
         cap and are stopped when the session ends; start anything meant to outlive a command \
         as a background command.",
        names.len(),
        crate::caps::clean_label(&shown.join(", "))
    )
}

fn tail(text: &str) -> String {
    // Any Imperium key is masked before the cut, so the cut cannot leave part of one in the
    // clear.
    let text = imperium_api::mask_keys(text);
    let count = text.chars().count();
    if count <= MAX_STREAM_CHARS {
        return text.into_owned();
    }
    let kept: String = text.chars().skip(count - MAX_STREAM_CHARS).collect();
    format!(
        "[{} earlier characters omitted]\n{kept}",
        count - MAX_STREAM_CHARS
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lingering_line_counts_and_names_what_is_left() {
        let names: Vec<String> = ["sccache", "node", "a", "b", "c", "d"]
            .into_iter()
            .map(String::from)
            .collect();
        let text = lingering_text(&names);
        assert!(text.starts_with("\n6 process(es)"), "{text}");
        assert!(text.contains("sccache, node, a, b, c, ..."), "{text}");
        assert!(!text.contains("  "), "no runs of spaces: {text}");
        assert!(text.contains("background command"), "{text}");
    }

    #[tokio::test]
    async fn output_and_exit_code_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let output = run_command(&workspace, "echo hello && exit 3", Duration::from_secs(30))
            .await
            .unwrap();
        assert!(output.starts_with("exit code 3"), "{output}");
        assert!(output.contains("hello"), "{output}");
    }

    #[tokio::test]
    async fn quoted_arguments_reach_the_shell_intact() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        std::fs::write(dir.path().join("two words.txt"), "inside").unwrap();
        let read = if cfg!(windows) {
            r#"type "two words.txt""#
        } else {
            r#"cat "two words.txt""#
        };
        let output = run_command(&workspace, read, Duration::from_secs(30))
            .await
            .unwrap();
        assert!(output.contains("inside"), "{output}");
    }

    /// With no caps too (a test has no cap source), an agent's command and what it starts are in
    /// this process's agent job.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_command_and_its_children_are_in_the_agent_job() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let processes = workspace.processes().clone();
        let id = processes
            .start(
                &workspace,
                r#"powershell -NoProfile -Command "Write-Output \"pid=$PID;\"; Start-Sleep 60""#,
            )
            .unwrap();
        let mut found: Option<u32> = None;
        for _ in 0..300 {
            let output = processes.output(&id, Some(0)).unwrap();
            // The header repeats the command line, so only the text after it counts.
            found = output
                .split_once("--- output")
                .and_then(|(_, text)| text.split_once("pid=")?.1.split_once(';')?.0.parse().ok());
            if found.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let pid = found.expect("the command prints its process id");
        let inside = imperium_limits::windows::in_agent_job(std::process::id(), pid);
        processes.stop_all_now();
        assert!(inside.unwrap(), "the command's child is outside the job");
    }

    #[tokio::test]
    async fn commands_past_the_timeout_are_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let slow = if cfg!(windows) {
            "ping -n 4 127.0.0.1 > NUL"
        } else {
            "sleep 4"
        };
        assert!(matches!(
            run_command(&workspace, slow, Duration::from_millis(500)).await,
            Err(ToolError::Timeout(_))
        ));
    }

    #[test]
    fn long_output_keeps_the_tail() {
        let long = "a".repeat(MAX_STREAM_CHARS) + "END";
        let kept = tail(&long);
        assert!(kept.starts_with("[3 earlier characters omitted]"));
        assert!(kept.ends_with("END"));
    }

    #[test]
    fn a_bare_program_name_is_found_through_pathext() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(second.path().join("npx.cmd"), "").unwrap();
        std::fs::write(second.path().join("node.exe"), "").unwrap();
        let path = std::env::join_paths([first.path(), second.path()]).unwrap();
        // Lower case: the files are lower case, and Linux (where this test also runs) matches case.
        let found = resolve_in("npx", &path, ".com;.exe;.bat;.cmd").unwrap();
        assert_eq!(found, second.path().join("npx.cmd"));
        // The first extension in PATHEXT that exists wins, and a name with an extension or a
        // folder part is left alone.
        assert_eq!(
            resolve_in("node", &path, ".exe;.cmd").unwrap(),
            second.path().join("node.exe")
        );
        assert!(resolve_in("npx.cmd", &path, ".CMD").is_none());
        assert!(resolve_in("dir/npx", &path, ".CMD").is_none());
        assert!(resolve_in("missing", &path, ".CMD").is_none());
    }
}
