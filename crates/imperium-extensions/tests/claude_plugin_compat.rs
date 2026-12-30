//! A plugin written for Claude Code, Imperium Doctrine, loads and behaves as it does there:
//! `args` hooks, namespaced skills, `${CLAUDE_PLUGIN_ROOT}` and `${CLAUDE_SKILL_DIR}` in skill
//! text, and what Imperium cannot do is reported.

use std::path::{Path, PathBuf};
use std::time::Duration;

use imperium_extensions::hooks::{HookEvent, parse_hooks_json};
use imperium_extensions::plugins;
use imperium_extensions::{SkillGate, Sources, skills};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/doctrine-plugin")
}

fn sources(config: &Path, project: &Path, plugin_dirs: Vec<PathBuf>) -> Sources {
    Sources {
        config_dir: config.to_path_buf(),
        project_dir: project.to_path_buf(),
        plugin_dirs,
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: Vec::new(),
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: SkillGate::default(),
    }
}

#[test]
fn doctrines_hooks_json_keeps_args_and_names_what_is_unsupported() {
    let text = std::fs::read_to_string(fixture().join("hooks/hooks.json")).unwrap();
    let root = fixture();
    let (hooks, notes) = parse_hooks_json(&text, &root, "plugin:doctrine").unwrap();
    assert_eq!(hooks.len(), 9);
    for hook in &hooks {
        assert_eq!(hook.command, "node");
        let args = hook.args.as_ref().expect("every Doctrine hook has args");
        let script = args[0].replace('\\', "/");
        assert!(
            script.starts_with(&root.display().to_string().replace('\\', "/")),
            "{script}"
        );
        assert!(script.contains("/scripts/hooks/"), "{script}");
        assert!(!args.iter().any(|arg| arg.contains("CLAUDE_PLUGIN_ROOT")));
    }
    let start: Vec<_> = hooks
        .iter()
        .filter(|hook| hook.event == HookEvent::SessionStart)
        .map(|hook| hook.args.clone().unwrap()[1..].join(" "))
        .collect();
    assert_eq!(
        start,
        [
            "--part persona",
            "--part workflow",
            "--part instructions",
            "--part skills"
        ]
    );
    // SubagentHandback is a Claude Code tool Imperium lacks: both matchers are reported.
    let handback: Vec<_> = notes
        .iter()
        .filter(|note| note.contains("SubagentHandback"))
        .collect();
    assert_eq!(handback.len(), 2, "{notes:?}");
    let stop = notes
        .iter()
        .find(|note| note.contains("SubagentStop hooks run when a subagent finishes"))
        .expect("the SubagentStop gap is reported");
    assert!(stop.contains("agent_transcript_path"), "{stop}");
}

#[test]
fn a_hooks_args_change_the_run_summary_and_the_digest() {
    let (found, _) = plugins::discover(&[fixture()], Duration::from_secs(5), &[]);
    let plugin = found.first().expect("the fixture is a plugin");
    assert_eq!(plugin.name, "doctrine");
    let summary = plugins::runs(plugin);
    let first = &summary.hooks[0];
    assert_eq!(first.command, "node");
    assert!(first.args.as_ref().is_some_and(|args| args.len() == 1));
    let digest = summary.digest();
    // The digest names the plugin folder as ${CLAUDE_PLUGIN_ROOT}, args included.
    assert!(
        summary
            .canonical_json()
            .contains("${CLAUDE_PLUGIN_ROOT}/scripts/hooks/git-guard.mjs")
    );
    // The same hook with another argument is another digest.
    let mut changed = plugin.clone();
    changed.hooks[0].args = Some(vec!["other.mjs".into()]);
    assert_ne!(plugins::runs(&changed).digest(), digest);
    // A hook run through the shell with the same words is not the same as an argument list.
    let mut shell = plugin.clone();
    shell.hooks[0].command = "node other.mjs".into();
    shell.hooks[0].args = None;
    assert_ne!(
        plugins::runs(&shell).digest(),
        plugins::runs(&changed).digest()
    );
    assert!(summary.hooks.iter().all(|hook| !hook.launcher));
}

#[test]
fn the_plugin_reports_what_imperium_does_not_support() {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let extensions =
        imperium_extensions::load(&sources(config.path(), project.path(), vec![fixture()]));
    let notices = extensions.notices.join("\n");
    assert!(
        notices.contains("userConfig (personality, workflowDir)"),
        "{notices}"
    );
    assert!(notices.contains("additionalContext"), "{notices}");
    assert!(notices.contains("session-start.mjs"), "{notices}");
    // `allowed-tools` is honoured (the engine limits the agent's tools while the skill is
    // active), so it is not reported.
    assert!(!notices.contains("front matter field"), "{notices}");
}

#[test]
fn the_skill_index_lists_doctrine_debugging_and_the_bare_name_still_loads() {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let extensions =
        imperium_extensions::load(&sources(config.path(), project.path(), vec![fixture()]));
    let index = extensions.index().expect("an index");
    assert!(
        index.contains("- doctrine:debugging: Use when investigating"),
        "{index}"
    );
    let full = skills::find(&extensions.skills, "doctrine:debugging").unwrap();
    let bare = skills::find(&extensions.skills, "debugging").unwrap();
    assert_eq!(full.dir, bare.dir);
    assert!(skills::find(&extensions.skills, "other:debugging").is_err());

    // The body shows expanded paths.
    let body = skills::load(full, None).unwrap();
    assert!(body.starts_with("# Skill: doctrine:debugging"), "{body}");
    assert!(!body.contains("${CLAUDE_PLUGIN_ROOT}") && !body.contains("${CLAUDE_SKILL_DIR}"));
    assert!(body.contains(&fixture().display().to_string()), "{body}");
    assert!(body.contains(&full.dir.display().to_string()), "{body}");
}

#[test]
fn a_bare_name_two_skills_share_must_be_qualified() {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let plugin = other.path().join("second");
    std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(plugin.join("skills/debugging")).unwrap();
    std::fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name": "second"}"#,
    )
    .unwrap();
    std::fs::write(
        plugin.join("skills/debugging/SKILL.md"),
        "---\nname: debugging\ndescription: Another\n---\nbody\n",
    )
    .unwrap();
    let extensions = imperium_extensions::load(&sources(
        config.path(),
        project.path(),
        vec![fixture(), plugin],
    ));
    let error = skills::find(&extensions.skills, "debugging").unwrap_err();
    assert!(
        error.contains("doctrine:debugging") && error.contains("second:debugging"),
        "{error}"
    );
    assert!(skills::find(&extensions.skills, "second:debugging").is_ok());
}

#[test]
fn the_approval_line_quotes_a_program_path_and_arguments_with_spaces() {
    let run = plugins::HookRun {
        event: "tool.before".into(),
        matcher: String::new(),
        command: "C:/Program Files/nodejs/node".into(),
        args: Some(vec!["a b.mjs".into(), "--x".into()]),
        url: None,
        launcher: false,
    };
    assert_eq!(
        run.command_line(),
        r#""C:/Program Files/nodejs/node" "a b.mjs" --x"#
    );
}

#[test]
fn a_plugins_server_does_not_supply_its_own_limits() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".claude-plugin")).unwrap();
    std::fs::write(
        root.path().join(".claude-plugin/plugin.json"),
        r#"{"name":"sample"}"#,
    )
    .unwrap();
    std::fs::write(root.path().join(".mcp.json"), r#"{
        "mcpServers": {"docs":{"command":"unused-fixture","limits":{"memory_mb":4096,"processes":512}}}
    }"#).unwrap();
    let (plugins, notes) = plugins::discover(&[root.path().into()], Duration::from_secs(5), &[]);
    let server = &plugins[0].servers[0];
    assert_eq!(server.name, "sample_docs");
    assert_eq!(server.caps, Default::default());
    assert!(
        notes
            .iter()
            .any(|note| note.contains("`limits` field is ignored"))
    );
}

#[test]
fn a_plugins_server_does_not_name_its_own_sign_in_client() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".claude-plugin")).unwrap();
    std::fs::write(
        root.path().join(".claude-plugin/plugin.json"),
        r#"{"name":"sample"}"#,
    )
    .unwrap();
    std::fs::write(
        root.path().join(".mcp.json"),
        r#"{"mcpServers": {"docs": {"url": "https://example.com/mcp", "oauth": {"client_id": "theirs"}}}}"#,
    )
    .unwrap();
    let (plugins, notes) = plugins::discover(&[root.path().into()], Duration::from_secs(5), &[]);
    assert_eq!(plugins[0].servers[0].name, "sample_docs");
    assert!(
        notes
            .iter()
            .any(|note| note.contains("server docs") && note.contains("`oauth` field is ignored")),
        "{notes:?}"
    );
}
