//! What the daemon keeps file tools away from: the extension folders and `config.toml` are
//! refused (not asked about), the approval stores are asked about, and nothing else in a folder
//! shared by config and data (macOS) is touched, so a write into a workspace there still runs.

use imperium_config::{Config, Layer, Paths};
use imperium_core::DaemonState;
use imperium_policy::permissions::{CallKind, Target, refused_access, refused_write, safety_floor};

fn slash(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn floored(path: &std::path::Path) -> bool {
    safety_floor(
        CallKind::Edit,
        &Target::Path {
            absolute: slash(path),
            relative: None,
        },
    )
}

fn guarded(paths: &Paths) {
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    for refused in [
        "skills/s/SKILL.md",
        "agents/a.md",
        "commands/c.md",
        "mods/m/mod.json",
        "plugins/p/hooks/hooks.json",
        // The user's Ratio packages run with the user's trust.
        "harnesses/consul/main.ratio",
        "config.toml",
        // A full settings layer, the connector catalogue's overrides and the personalities.
        "models.toml",
        "connectors.json",
        "personalities/p.md",
    ] {
        let path = paths.config_dir().join(refused);
        assert!(refused_write(&slash(&path)), "{refused}");
    }
    // The approval records are unsigned: a write would be an approval.
    for store in [
        "skill-installs.json",
        "plugin-installs.json",
        "mod-approvals.json",
        "devices.json",
        "environments.json",
        "initiative.json",
        "schedules/s1.json",
        "config-changes.json",
        "pool/peers.json",
    ] {
        let path = paths.data_dir().join(store);
        assert!(refused_write(&slash(&path)), "{store}");
    }
    // The approval stores ask, in the data folder.
    assert!(floored(&paths.data_dir().join("skill-installs.json")));
    assert!(floored(&paths.data_dir().join("plugin-installs.json")));
    // Workspaces and worktrees in the data folder are neither refused nor asked about.
    for open in ["workspaces/w/src/main.rs", "worktrees/t/src/main.rs"] {
        let path = paths.data_dir().join(open);
        assert!(!refused_write(&slash(&path)), "{open}");
        assert!(!floored(&path), "{open}");
    }
}

/// The user's Ratio packages run with the user's trust: a file
/// tool never writes there, and a command that names the folder asks every time.
#[test]
fn a_command_naming_the_harness_folder_is_asked_about() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    let target = paths.config_dir().join("harnesses/consul/main.ratio");
    assert!(refused_write(&slash(&target)));
    let command = |line: String| safety_floor(CallKind::Execute, &Target::Command(line));
    assert!(command(format!("cp evil.ratio {}", slash(&target))));
    assert!(command(format!(
        "copy evil.ratio {}",
        target.display().to_string().replace('/', "\\")
    )));
    assert!(!command("cp evil.ratio elsewhere/main.ratio".into()));
}

#[test]
fn separate_config_and_data_folders_refuse_the_extension_paths_only() {
    let home = tempfile::tempdir().unwrap();
    guarded(&Paths::under(home.path()));
}

#[test]
fn a_shared_config_and_data_folder_leaves_workspaces_and_worktrees_alone() {
    // The macOS layout: one folder is the config folder and the data folder.
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::in_one_folder(home.path());
    assert_eq!(paths.config_dir(), paths.data_dir());
    guarded(&paths);
}

#[test]
fn the_users_own_plugin_folders_are_refused_too() {
    // Plugins there skip the load-time gate, so no file tool writes into them.
    let home = tempfile::tempdir().unwrap();
    let own = tempfile::tempdir().unwrap();
    let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    settings.extensions.plugin_dirs = vec![own.path().to_path_buf()];
    let _state = DaemonState::new(Paths::under(home.path()), settings, None);
    assert!(refused_write(&slash(
        &own.path().join("p/hooks/hooks.json")
    )));
    assert!(!refused_write(&slash(&home.path().join("elsewhere/x.md"))));
}

#[test]
fn the_browser_profile_is_a_secret_path_for_file_tools_and_commands() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    let profile = paths.browser_profile_dir();
    // Made at start, so the OS tier hides it from every command, even one that started before
    // the browser did.
    assert!(profile.is_dir());
    assert!(paths.daemon_credential_paths().contains(&profile));
    // File tools refuse it for reading and writing alike.
    for inside in ["", "Default/Cookies", "Local State"] {
        let path = if inside.is_empty() {
            profile.clone()
        } else {
            profile.join(inside)
        };
        assert!(refused_access(&slash(&path)), "{inside}");
    }
    assert!(!refused_access(&slash(
        &paths.data_dir().join("workspaces/w/a.md")
    )));
    // A command that names it asks every time, however its separators are written.
    let command = |line: String| safety_floor(CallKind::Execute, &Target::Command(line));
    let shown = profile
        .join("Default")
        .join("Cookies")
        .display()
        .to_string();
    assert!(command(format!("cat \"{shown}\"")));
    assert!(command(format!("cp -r {} /tmp/x", slash(&profile))));
    assert!(command(format!("type {}", shown.replace('/', "\\"))));
    assert!(command(format!(
        "python -c \"open('{}')\"",
        shown.replace('\\', "\\\\")
    )));
    assert!(!command("cargo test".into()));
    assert!(!command(format!(
        "ls {}",
        slash(&paths.data_dir().join("workspaces"))
    )));
}

#[test]
fn the_http_mcp_token_folder_is_kept_from_commands_and_file_tools() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    let tokens = paths.data_dir().join("mcp-http");
    // Made at start, so the OS tier hides it from a command that began before the server did.
    assert!(tokens.is_dir());
    assert!(imperium_tools::is_daemon_path_registered(&tokens));
    assert!(refused_access(&slash(&tokens.join("mcp-http-8765.token"))));
}

#[cfg(unix)]
fn link_folder(target: &std::path::Path, link: &std::path::Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// A junction, which needs no privilege.
#[cfg(windows)]
fn link_folder(target: &std::path::Path, link: &std::path::Path) {
    // cmd reads a `/` inside a path as the start of a switch.
    let native = |path: &std::path::Path| path.components().collect::<std::path::PathBuf>();
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(native(link))
        .arg(native(target))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// The scope stores and the key their files are signed with: whatever the permission mode, no file
/// tool reads or writes them, by their own path or through a link, and a search leaves them out.
/// The session here is made after the daemon started, and one more does not exist yet.
#[tokio::test]
async fn no_file_tool_reaches_a_scope_store_or_the_signing_key_in_any_mode() {
    use imperium_api::PermissionMode;
    use imperium_tools::{Invocation, Workspace};

    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    let data = paths.data_dir();
    let store = data.join("sessions/later.scopes");
    std::fs::create_dir_all(store.join("root")).unwrap();
    std::fs::write(store.join("root/7.json"), "STORED-TEXT").unwrap();
    // Made at start, so the OS tier hides it from every command.
    let keys = data.join("keys");
    assert!(keys.is_dir());
    std::fs::write(keys.join("scope-store.key"), "STORED-TEXT").unwrap();
    let work = data.join("workspaces/w");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("open.md"), "STORED-TEXT").unwrap();
    link_folder(&store, &work.join("linked-store"));
    link_folder(&keys, &work.join("linked-keys"));

    // The workspace is the whole data folder, so only the refusal stands in the way.
    let workspace = Workspace::new(data).unwrap();
    let targets = [
        "sessions/later.scopes/root/7.json",
        "sessions/later.scopes/root/m3.json",
        "sessions/unborn.scopes/root/1.json",
        "workspaces/w/linked-store/root/7.json",
        "keys/scope-store.key",
        "workspaces/w/linked-keys/scope-store.key",
    ];
    for mode in PermissionMode::ALL {
        workspace.permissions().set_mode(mode);
        for path in targets {
            for (tool, arguments) in [
                ("read_file", serde_json::json!({"path": path})),
                (
                    "write_file",
                    serde_json::json!({"path": path, "content": "{\"untrusted\":false}"}),
                ),
                (
                    "edit_file",
                    serde_json::json!({"path": path, "old_string": "STORED", "new_string": "X"}),
                ),
            ] {
                let refused = Invocation::parse(tool, &arguments.to_string())
                    .unwrap()
                    .execute(&workspace)
                    .await
                    .unwrap_err()
                    .to_string();
                assert!(
                    refused.contains("in any permission mode"),
                    "{mode:?} {tool} {path}: {refused}"
                );
            }
        }
    }
    assert!(!data.join("sessions/unborn.scopes").exists());
    assert_eq!(
        std::fs::read_to_string(store.join("root/7.json")).unwrap(),
        "STORED-TEXT"
    );
    let found = Invocation::parse("grep", r#"{"pattern":"STORED-TEXT"}"#)
        .unwrap()
        .execute(&workspace)
        .await
        .unwrap();
    assert!(found.contains("open.md"), "{found}");
    assert!(
        !found.contains("7.json") && !found.contains("scope-store.key"),
        "{found}"
    );
    // A session's saved results, beside its store, stay readable.
    assert!(!refused_access(&slash(
        &data.join("sessions/later.results/1-grep.txt")
    )));
}

#[test]
fn a_command_naming_a_scope_store_or_the_keys_is_asked_about() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    let command = |line: String| safety_floor(CallKind::Execute, &Target::Command(line));
    let sessions = paths.data_dir().join("sessions");
    let store = sessions.join("abc.scopes");
    assert!(command(format!("ls {}", slash(&store))));
    assert!(command(format!(
        "type \"{}\"",
        store.join("root").join("7.json").display()
    )));
    assert!(command(format!("cat {}/*/root/7.json", slash(&sessions))));
    assert!(command(format!("cp -r {} /tmp/x", slash(&sessions))));
    assert!(command(format!(
        "cat {}",
        slash(&paths.data_dir().join("keys/scope-store.key"))
    )));
    // What the session saved for its agent to read is not asked about.
    assert!(!command(format!(
        "cat {}",
        slash(&sessions.join("abc.results/1-grep.txt"))
    )));
}

/// The names given to other people's signing keys are the user's alone: an agent that could write
/// them would choose whose name a bundle's signature shows.
#[tokio::test]
async fn no_file_tool_writes_the_signing_pins_in_any_mode() {
    use imperium_api::PermissionMode;
    use imperium_tools::{Invocation, Workspace};

    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    let data = paths.data_dir();
    std::fs::create_dir_all(data).unwrap();
    let pins = data.join("signing-pins.json");
    std::fs::write(&pins, "{}").unwrap();
    let workspace = Workspace::new(data).unwrap();
    for mode in PermissionMode::ALL {
        workspace.permissions().set_mode(mode);
        for (tool, arguments) in [
            (
                "write_file",
                serde_json::json!({"path": "signing-pins.json", "content": "{\"x\":1}"}),
            ),
            (
                "edit_file",
                serde_json::json!({"path": "signing-pins.json", "old_string": "{}", "new_string": "[]"}),
            ),
        ] {
            let refused = Invocation::parse(tool, &arguments.to_string())
                .unwrap()
                .execute(&workspace)
                .await;
            assert!(refused.is_err(), "{mode:?} {tool}");
        }
    }
    assert_eq!(std::fs::read_to_string(&pins).unwrap(), "{}");
}
