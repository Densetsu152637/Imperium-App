//! `imperium runtime ncm use|status`: the `ncm-server` that serves NCM (Princeps) models. There
//! are no release builds yet, so the user builds it and approves it here, at a terminal; nothing
//! is searched for on `PATH` or downloaded ([`imperium_local::ncm_runtime`]).

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::bail;
use imperium_config::Paths;
use imperium_local::caller::Verdict;
use imperium_local::{ncm_release, ncm_runtime};
use imperium_protocol::methods::EnvironmentInfo;

use crate::rpc::block_on;
use crate::vllm::confirm;

/// Why an approval cannot happen here: only a person at a terminal approves an `ncm-server`
/// (an agent's command, a script or a pipe cannot), so there is no `--yes`.
fn refuse_unless_interactive(interactive: bool) -> anyhow::Result<()> {
    if !interactive {
        bail!(
            "approving an ncm-server needs you at a terminal: run `imperium runtime ncm use \
             <path>` yourself in an interactive shell (it cannot be approved from a script, a \
             pipe or an agent)"
        );
    }
    Ok(())
}

/// Folders agents write to, where an approved binary must not be: the session workspaces, the
/// folders worktrees go in and the temporary folders. The worktree folders come from the one
/// resolver (`WorktreeSettings::worktree_roots`: the fixed part of `worktrees.*`, with the
/// deprecated `sessions.worktree_dir` read as it is everywhere else) plus each environment's own
/// worktree folder, which wins over `[worktrees]` for that environment's sessions.
fn agent_folders(
    paths: &Paths,
    settings: &imperium_config::Settings,
    environments: &[EnvironmentInfo],
) -> Vec<PathBuf> {
    let mut folders = vec![settings.workspaces.root(paths)];
    folders.extend(
        settings
            .worktrees
            .worktree_roots(&settings.sessions, paths.data_dir()),
    );
    folders.extend(
        environments
            .iter()
            .filter_map(|env| env.worktree_dir.as_deref())
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from),
    );
    folders.extend(ncm_runtime::temp_folders());
    folders
}

/// The saved environments, for their worktree folder overrides. One that cannot be read is
/// not a reason to refuse an approval (it was not read here before): it is warned about, and
/// only the global worktree folders are refused.
fn environment_overrides(paths: &Paths) -> Vec<EnvironmentInfo> {
    crate::permissions::stored_environments(paths).unwrap_or_else(|error| {
        eprintln!(
            "warning: {error:#}; environments' own worktree folders are not checked for this \
             approval"
        );
        Vec::new()
    })
}

/// `imperium runtime ncm use <path>`: shows the binary's path, size and SHA-256 without running
/// it; once the user approves at a terminal, copies it into the data folder, asks the copy for
/// its version (and, when that does not say, the user whether it has CUDA), and sets
/// `runtime.cursus.custom_path`.
pub fn use_server(path: PathBuf) -> anyhow::Result<()> {
    use_server_with(
        path,
        approval_context,
        |question| confirm(question, false),
        ncm_runtime::probe,
    )
}

fn approval_context() -> anyhow::Result<(Paths, Vec<PathBuf>, Verdict)> {
    let caller = crate::local::refuse_for_agents("approving an ncm-server")?;
    refuse_unless_interactive(std::io::stdin().is_terminal())?;
    let paths = Paths::from_env()?;
    let settings = imperium_config::load(&paths, None, std::env::vars())?.settings()?;
    let environments = environment_overrides(&paths);
    let forbidden = agent_folders(&paths, &settings, &environments);
    Ok((paths, forbidden, caller))
}

fn use_server_with(
    path: PathBuf,
    context: impl FnOnce() -> anyhow::Result<(Paths, Vec<PathBuf>, Verdict)>,
    mut ask: impl FnMut(&str) -> anyhow::Result<bool>,
    probe: impl FnOnce(&Path, &Path) -> ncm_runtime::Probe,
) -> anyhow::Result<()> {
    let (paths, forbidden, caller) = context()?;
    let candidate = ncm_runtime::inspect(&path, &forbidden).map_err(anyhow::Error::msg)?;
    let prompt = format!(
        "ncm-server to approve (not run yet):\n  path:    {}\n  size:    {} bytes\n  SHA-256: {}\n\
         Imperium copies it to {} and runs only that copy, checked against this hash at every \
         launch.\nApprove this ncm-server?",
        candidate.path.display(),
        candidate.size,
        candidate.sha256,
        ncm_runtime::copy_dir(paths.data_dir(), &candidate.sha256).display()
    );
    if !ask(&prompt)? {
        bail!("not approved; nothing changed");
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let approval = ncm_runtime::approve(
        paths.data_dir(),
        &candidate,
        now,
        caller,
        probe,
        |version| {
            let question = format!(
                "Its version ({}) does not say whether it was built with `--features cuda`. Was \
                 it?",
                version.unwrap_or("no answer to --version")
            );
            // An answer that cannot be read leaves no approval behind.
            ask(&question).map_err(|error| error.to_string())
        },
    )
    .map_err(anyhow::Error::msg)?;
    imperium_config::set_user_setting(
        &paths,
        "runtime.cursus.custom_path",
        &serde_json::Value::from(approval.source.display().to_string()),
        std::env::vars(),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    let (build, gpu) = if approval.cuda {
        ("with CUDA", "use")
    } else {
        ("CPU only", "leave")
    };
    println!(
        "Approved (SHA-256 {}, {build}). NCM models load with it from their next load; restart \
         the daemon for runtime.cursus.device = auto to {gpu} the GPU.",
        approval.sha256
    );
    Ok(())
}

/// `imperium runtime ncm install` and `update`: downloads the release Imperium pins and installs
/// it, once the user confirms at a terminal (there is no --yes). Without a pin it refuses before
/// anything is asked or fetched.
pub fn install(update: bool) -> anyhow::Result<()> {
    let caller = crate::local::refuse_for_agents("installing ncm-server")?;
    let paths = Paths::from_env()?;
    let file = ncm_release::pin_file();
    let platform = imperium_local::hardware::platform();
    let (pin, assets) = file.select(&platform).map_err(anyhow::Error::msg)?;
    let current = ncm_release::installed(paths.data_dir()).map_err(anyhow::Error::msg)?;
    if update {
        match &current {
            None => bail!("no release is installed; run `imperium runtime ncm install`"),
            Some(current) if current.tag == pin.tag => {
                println!("ncm-server {} is already installed.", pin.tag);
                return Ok(());
            }
            Some(_) => {}
        }
    }
    if !std::io::stdin().is_terminal() {
        bail!("installing ncm-server needs you at a terminal; nothing changed");
    }
    let question = format!(
        "Download ncm-server {} from github.com/{} and install it?",
        pin.tag, pin.repository
    );
    if !confirm(&question, false)? {
        bail!("not approved; nothing changed");
    }
    let (release, (_downloads, archives)) = block_on(async {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()?;
        let release = ncm_release::fetch(&http, imperium_local::runtime::GITHUB_API, pin)
            .await
            .map_err(anyhow::Error::msg)?;
        let archives = ncm_release::download(&http, &release, &assets)
            .await
            .map_err(anyhow::Error::msg)?;
        Ok((release, archives))
    })?;
    let installed = ncm_release::place(
        paths.data_dir(),
        &file,
        &platform,
        &release,
        &archives,
        unix_now(),
        caller,
    )
    .map_err(anyhow::Error::msg)?;
    println!(
        "Installed ncm-server {}. NCM models load with it from their next load.",
        installed.tag
    );
    Ok(())
}

/// `imperium runtime ncm remove`: removes the installed release, at a terminal. A build approved
/// with `runtime ncm use` stays.
pub fn remove() -> anyhow::Result<()> {
    crate::local::refuse_for_agents("removing ncm-server")?;
    if !std::io::stdin().is_terminal() {
        bail!("removing ncm-server needs you at a terminal; nothing changed");
    }
    let paths = Paths::from_env()?;
    if !confirm("Remove the installed ncm-server release?", false)? {
        bail!("not approved; nothing changed");
    }
    match ncm_release::remove(paths.data_dir()).map_err(anyhow::Error::msg)? {
        Some(tag) => println!("Removed ncm-server {tag}."),
        None => println!("No ncm-server release is installed."),
    }
    Ok(())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The lines `status` adds about an installed release and a newer pinned one.
fn release_status(paths: &Paths) -> anyhow::Result<()> {
    let Some(current) = ncm_release::installed(paths.data_dir()).map_err(anyhow::Error::msg)?
    else {
        return Ok(());
    };
    println!("Installed ncm-server release: {}", current.tag);
    let update = imperium_config::load(paths, None, std::env::vars())?
        .settings()?
        .runtime
        .cursus
        .update;
    if let Some(tag) = ncm_release::waiting(&ncm_release::pin_file(), Some(&current), &update) {
        println!("Release {tag} is pinned: run `imperium runtime ncm update` to install it.");
    }
    Ok(())
}

/// `imperium runtime ncm status`: the approved build, and whether its copy is intact.
pub fn status() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    release_status(&paths)?;
    match ncm_runtime::approved(paths.data_dir()).map_err(anyhow::Error::msg)? {
        None => match ncm_runtime::verify(paths.data_dir()) {
            Ok(verified) => println!("  runs from: {}", verified.program.display()),
            Err(problem) => println!("{problem}."),
        },
        Some(approval) => {
            println!("Approved ncm-server: {}", approval.source.display());
            println!("  SHA-256: {}", approval.sha256);
            if let Some(version) = &approval.version {
                println!("  version: {version}");
            }
            println!(
                "  CUDA:    {}",
                if approval.cuda {
                    "yes"
                } else {
                    "no (CPU only)"
                }
            );
            match ncm_runtime::verify(paths.data_dir()) {
                Ok(verified) => println!("  runs from: {}", verified.program.display()),
                Err(problem) => println!("  {problem}"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn approving_needs_a_terminal() {
        let error = refuse_unless_interactive(false).unwrap_err().to_string();
        assert!(error.contains("terminal"), "{error}");
        assert!(refuse_unless_interactive(true).is_ok());
    }

    #[test]
    fn there_is_no_way_to_approve_without_being_asked() {
        // `--yes` is not a flag of `runtime ncm use`: a run without a terminal cannot pass one.
        let with_yes = [
            "imperium",
            "runtime",
            "ncm",
            "use",
            "/x/ncm-server",
            "--yes",
        ];
        assert!(crate::cli::Cli::try_parse_from(with_yes).is_err());
        let plain = ["imperium", "runtime", "ncm", "use", "/x/ncm-server"];
        assert!(crate::cli::Cli::try_parse_from(plain).is_ok());
    }

    #[test]
    fn relative_paths_are_refused_before_the_hash_prompt() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let error = use_server_with(
            PathBuf::from("ncm-server"),
            || Ok((paths.clone(), Vec::new(), Verdict::User)),
            |_| panic!("a relative path reached the hash prompt"),
            |_, _| panic!("a relative path reached the version probe"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("is not an absolute path"));
        assert!(!paths.data_dir().join("runtimes").exists());
        assert!(!paths.user_config_file().exists());
    }

    #[test]
    fn the_hash_prompt_precedes_the_probe_and_settings_write() {
        use std::cell::Cell;

        use sha2::{Digest, Sha256};

        const BUILD: &[u8] = b"test build";
        const SETTINGS: &str = "[runtime.cursus]\ndevice = \"cpu\"\n";

        for assent in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let paths = Paths::under(home.path());
            let config = paths.user_config_file();
            std::fs::create_dir_all(paths.config_dir()).unwrap();
            std::fs::write(&config, SETTINGS).unwrap();
            let program = home.path().join(ncm_runtime::exe_name());
            std::fs::write(&program, BUILD).unwrap();
            let hash: String = Sha256::digest(BUILD)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let reviewed = Cell::new(false);
            let probes = Cell::new(0);
            let result = use_server_with(
                program.clone(),
                || Ok((paths.clone(), Vec::new(), Verdict::User)),
                |question| {
                    assert!(question.contains(&format!("SHA-256: {hash}")));
                    assert_eq!(std::fs::read_to_string(&config).unwrap(), SETTINGS);
                    assert_eq!(probes.get(), 0);
                    assert!(!reviewed.replace(true), "asked twice");
                    Ok(assent)
                },
                |copy, cwd| {
                    assert!(reviewed.get() && assent, "probed before assent");
                    assert_eq!(std::fs::read_to_string(&config).unwrap(), SETTINGS);
                    assert_eq!(copy.parent(), Some(cwd));
                    assert_ne!(copy, program.as_path());
                    assert_eq!(std::fs::read(copy).unwrap(), BUILD);
                    probes.set(probes.get() + 1);
                    ncm_runtime::Probe {
                        version: Some("ncm-server fixture cpu".into()),
                        cuda: Some(false),
                    }
                },
            );
            assert!(reviewed.get());
            assert_eq!(probes.get(), u8::from(assent));
            let approval = ncm_runtime::approved(paths.data_dir()).unwrap();
            if assent {
                result.unwrap();
                assert_eq!(approval.unwrap().sha256, hash);
                let saved = imperium_config::load(&paths, None, std::iter::empty())
                    .unwrap()
                    .settings()
                    .unwrap();
                assert_eq!(
                    saved.runtime.cursus.custom_path.as_deref(),
                    Some(program.as_path())
                );
                assert_eq!(saved.runtime.cursus.device, "cpu");
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.to_string(), "not approved; nothing changed");
                assert!(approval.is_none());
                assert!(!paths.data_dir().join("runtimes").exists());
                assert_eq!(std::fs::read_to_string(&config).unwrap(), SETTINGS);
            }
        }
    }

    #[test]
    fn the_temporary_folders_are_agent_folders() {
        assert!(ncm_runtime::temp_folders().contains(&std::env::temp_dir()));
    }

    fn environment(worktree_dir: Option<&str>) -> EnvironmentInfo {
        EnvironmentInfo {
            id: "e".into(),
            name: "E".into(),
            icon: None,
            color: None,
            folders: vec!["/a".into()],
            runtime: imperium_protocol::methods::EnvironmentRuntime::Local,
            persistent_agent: false,
            agent_session_id: None,
            agents: Vec::new(),
            pet: None,
            pinned: false,
            permissions: Default::default(),
            project_worktrees: false,
            worktree_dir: worktree_dir.map(str::to_string),
            plugins: Default::default(),
            builtin: false,
            temporary: false,
        }
    }

    fn settings(toml: &str) -> imperium_config::Settings {
        imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("u".into()),
                toml.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap()
    }

    /// An unreadable environments file does not stop an approval: the overrides are skipped.
    #[test]
    fn an_unreadable_environments_file_leaves_no_overrides() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        assert!(environment_overrides(&paths).is_empty(), "no file");
        std::fs::create_dir_all(paths.data_dir()).unwrap();
        std::fs::write(paths.data_dir().join("environments.json"), "not json").unwrap();
        assert!(environment_overrides(&paths).is_empty(), "unreadable file");
        std::fs::write(
            paths.data_dir().join("environments.json"),
            serde_json::json!({"environments": [environment(Some("/own"))]}).to_string(),
        )
        .unwrap();
        assert_eq!(environment_overrides(&paths).len(), 1);
    }

    /// The worktree folders come from the same resolver as the worktrees themselves: a
    /// template's fixed part, a plain folder, the deprecated `sessions.worktree_dir`, and each
    /// environment's own folder.
    #[test]
    fn the_worktree_folders_are_agent_folders() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let root = if cfg!(windows) { "C:/srv" } else { "/srv" };
        let cases = [
            (
                format!(
                    "[worktrees]\nlocation = 'custom'\ncustom_path = '{root}/trees/wt-{{repo}}/{{branch}}'"
                ),
                PathBuf::from(format!("{root}/trees")),
            ),
            (
                format!("[worktrees]\nlocation = 'custom'\ncustom_path = '{root}/plain'"),
                PathBuf::from(format!("{root}/plain")),
            ),
            (
                format!("[sessions]\nworktree_dir = '{root}/legacy/'"),
                PathBuf::from(format!("{root}/legacy")),
            ),
            (
                "[worktrees]\nlocation = 'data'".to_string(),
                paths.data_dir().join("worktrees"),
            ),
        ];
        let own = format!("{root}/own");
        let environments = [environment(Some(&own)), environment(None)];
        for (toml, expected) in cases {
            let folders = agent_folders(&paths, &settings(&toml), &environments);
            assert!(folders.contains(&expected), "{toml}: {folders:?}");
            assert!(
                folders.contains(&PathBuf::from(&own)),
                "{toml}: {folders:?}"
            );
        }
    }
}
