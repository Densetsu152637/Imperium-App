//! How a server is started: an explicit program and arguments, a scrubbed environment, and
//! never anything from inside the project.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use imperium_lsp::discover::{self, Server};
use imperium_tools::{CapClass, CapScope, RunSpec, ToolError};

/// The only variables a server inherits; no token, endpoint or daemon variable is among them.
const PASSED: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "TEMP",
    "TMP",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "USER",
    "USERNAME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "GOROOT",
];

/// The child's whole environment.
pub(super) fn environment(project: &Path) -> Vec<(String, std::ffi::OsString)> {
    let mut out: Vec<(String, std::ffi::OsString)> = PASSED
        .iter()
        .filter_map(|name| std::env::var_os(name).map(|value| ((*name).to_owned(), value)))
        .collect();
    let dirs = search_dirs(project);
    if let Ok(path) = std::env::join_paths(dirs) {
        out.push(("PATH".to_owned(), path));
    }
    out.push(("NoDefaultCurrentDirectoryInExePath".to_owned(), "1".into()));
    out.push((imperium_tools::SPAWNED_MARK.to_owned(), "1".into()));
    out
}

fn search_dirs(project: &Path) -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|path| discover::search_path(&path, project))
        .unwrap_or_default()
}

/// Runs a discovery command from the neutral folder, so no version pin of a project applies.
async fn answer(
    program: &Path,
    args: &[&std::ffi::OsStr],
    neutral: &Path,
    project: &Path,
) -> Result<PathBuf, String> {
    let mut command = tokio::process::Command::new(program);
    imperium_ipc::close_inherited_on_exec(command.as_std_mut());
    command
        .args(args)
        .current_dir(neutral)
        .env_clear()
        .envs(environment(project))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let scope = CapScope::default();
    let run = RunSpec::new(CapClass::Lsp, "node discovery", &scope, None).with_clean_env(true);
    let output = imperium_tools::run_capped(command, run, None, Duration::from_secs(10))
        .await
        .map_err(|error| match error {
            ToolError::Timeout(_) => "node did not answer".to_owned(),
            _ => "node could not be run".to_owned(),
        })?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.code == Some(0) && !text.is_empty())
        .then(|| PathBuf::from(text))
        .ok_or_else(|| "node did not answer".to_owned())
}

/// The program and arguments that start `server`, and the folder they are read from.
/// `configured` is the user's own program for this server.
pub(super) async fn argv(
    server: &Server,
    configured: Option<&Path>,
    approved: bool,
    neutral: &Path,
    project: &Path,
) -> Result<(Vec<String>, PathBuf), String> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let dirs = search_dirs(project);
    let folder = |path: &Path| path.parent().map_or_else(|| path.into(), Path::to_path_buf);
    if let Some(program) = configured {
        // Inside the project only as the bytes the user approved.
        let program = if discover::runnable(program, project) {
            program.to_path_buf()
        } else if approved {
            project.join(program)
        } else {
            return Err("the configured program must be outside the project".into());
        };
        let mut argv = vec![text(&program)];
        argv.extend(server.args.iter().cloned());
        return Ok((argv, folder(&program)));
    }
    let Some(npm) = &server.npm else {
        let program = discover::find(&server.program, &dirs, project)
            .ok_or_else(|| format!("{} is not installed", server.program))?;
        let mut argv = vec![text(&program)];
        argv.extend(server.args.iter().cloned());
        return Ok((argv, folder(&program)));
    };
    std::fs::create_dir_all(neutral).map_err(|_| "no working folder for discovery")?;
    let found = discover::find("node", &dirs, project).ok_or("node is not installed")?;
    let node = answer(
        &found,
        &["-p".as_ref(), "process.execPath".as_ref()],
        neutral,
        project,
    )
    .await?;
    if !discover::runnable(&node, project) {
        return Err("the node found is inside the project".into());
    }
    let cli = discover::npm_cli(&node).ok_or("npm was not found beside node")?;
    let root = answer(
        &node,
        &[cli.as_os_str(), "root".as_ref(), "-g".as_ref()],
        neutral,
        project,
    )
    .await?;
    if !discover::runnable(&root, project) {
        return Err("the global package folder is inside the project".into());
    }
    let script = discover::package_script(&root, npm, project)?;
    if cfg!(windows)
        && let Some(prefix) = root.parent()
        && let Ok(shim) = std::fs::read_to_string(prefix.join(format!("{}.cmd", npm.bin)))
        && !discover::shim_agrees(&shim, npm, &script)
    {
        return Err(format!("the {} shim names another script", npm.bin));
    }
    let mut argv = vec![text(&node), text(&script)];
    argv.extend(server.args.iter().cloned());
    Ok((argv, root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_holds_no_token_or_daemon_variable() {
        let project = std::env::temp_dir().join("lang-env-project");
        let found = environment(&project);
        for (name, _) in &found {
            assert!(!name.starts_with("GH_") && name != "GITHUB_TOKEN");
            assert!(!name.starts_with("IMPERIUM_") || name == imperium_tools::SPAWNED_MARK);
        }
        assert!(
            found.iter().any(|(name, value)| {
                name == "NoDefaultCurrentDirectoryInExePath" && value == "1"
            })
        );
    }
}
