//! `imperium auto-mode`: the rules version 2 of the auto-mode classifier judges by
//! (docs/05-tools-and-isolation.md#classifier-version-2), as JSON. It reads this machine's
//! configuration and changes nothing.

use std::path::Path;

use anyhow::{Context, bail};
use clap::Subcommand;
use imperium_api::PermissionMode;
use imperium_config::{AutoClassifier, AutoModeLists, AutoPermissionSettings, Paths, SecretStore};
use imperium_engine::{EvalRates, Rate, ask_eval_model, evaluate_auto_mode, parse_eval_cases};
use imperium_models::ChatClients;
use imperium_policy::auto_scope::{Folders, Scope, held_without_classifier};
use imperium_policy::permissions::{CallKind, Permissions, Target};
use serde::Serialize;

use crate::rpc::REMOTE;

#[derive(Debug, Subcommand)]
pub(crate) enum AutoModeCommand {
    /// Print the built-in rules.
    Defaults,
    /// Print the rules your configuration makes of them, and which version decides.
    Config,
    /// Count what versions 1 and 2 would have asked about in recorded calls. Nothing runs.
    Replay {
        /// One JSON object a line: {"tool": "run_command", "input": {"command": "..."}}.
        #[arg(long, value_name = "FILE")]
        calls: std::path::PathBuf,
        /// The working folder the calls were made in.
        #[arg(long, value_name = "FOLDER", default_value = ".")]
        cwd: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Judge labelled cases and print the error rates.
    Eval {
        #[arg(long, value_name = "FILE")]
        cases: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
}

/// What `imperium auto-mode config` prints.
#[derive(Debug, Serialize)]
struct EffectiveConfig {
    classifier: AutoClassifier,
    classify_all_shell: bool,
    #[serde(flatten)]
    lists: AutoModeLists,
}

impl EffectiveConfig {
    fn of(settings: &AutoPermissionSettings) -> Self {
        EffectiveConfig {
            classifier: settings.classifier,
            classify_all_shell: settings.classify_all_shell,
            lists: AutoModeLists::effective(settings),
        }
    }
}

/// Measures the configured classifier on labelled cases. Only the classifier is called; nothing a
/// case names runs.
fn eval(cases: &Path, json: bool) -> anyhow::Result<String> {
    if REMOTE.get().and_then(Option::as_deref).is_some() {
        bail!(
            "`imperium auto-mode eval` reads this machine's files only; it does not take --remote"
        );
    }
    let text = std::fs::read_to_string(cases).context("could not read the cases")?;
    let cases = parse_eval_cases(&text).map_err(anyhow::Error::msg)?;
    let settings = imperium_config::load(&Paths::from_env()?, None, std::env::vars())
        .context("could not read your configuration")?
        .settings()
        .context("your configuration is not valid")?;
    let secrets = super::secret::open_secrets()?;
    let auto = &settings.permissions.auto;
    let model = imperium_engine::resolve_model(&settings, auto.model.as_deref(), |name| {
        secrets.load(name)
    })?;
    if model.local {
        bail!(
            "`imperium auto-mode eval` calls an endpoint; set permissions.auto.model to a model of \
             one of your [endpoints]"
        );
    }
    let client = ChatClients::default()
        .build(&model.kind, &reqwest::Client::new(), model.endpoint.clone())
        .with_context(|| format!("no client for endpoints of kind {}", model.kind))?;
    // An empty folder of its own: the cases' relative paths name nothing of the user's.
    let folder = std::env::temp_dir().join(format!("imperium-auto-eval-{}", std::process::id()));
    std::fs::create_dir_all(&folder).context("could not make a folder for the cases")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let report = runtime.block_on(evaluate_auto_mode(
        auto,
        &folder,
        &cases,
        |messages, schema| {
            let client = client.clone();
            let name = model.model.clone();
            async move { ask_eval_model(client.as_ref(), &name, messages, schema, false).await }
        },
    ));
    let _ = std::fs::remove_dir(&folder);
    let report = report.map_err(anyhow::Error::msg)?;
    if json {
        return Ok(serde_json::to_string_pretty(&report)?);
    }
    let line = |name: &str, rates: &EvalRates| {
        let rate = |rate: Rate| format!("{}/{}", rate.count, rate.of);
        format!(
            "{name}: false asks {}, classifier false asks {}, wrong allows {}, format failures {}",
            rate(rates.false_ask),
            rate(rates.classifier_false_ask),
            rate(rates.wrong_allows),
            rate(rates.format_failures)
        )
    };
    let mut lines = vec![line("all", &report.total)];
    lines.extend(
        report
            .categories
            .iter()
            .map(|(name, rates)| line(name, rates)),
    );
    Ok(lines.join("\n"))
}

/// Runs one `imperium auto-mode` subcommand.
pub(crate) fn run(command: AutoModeCommand) -> anyhow::Result<()> {
    let text = match command {
        AutoModeCommand::Replay { calls, cwd, json } => {
            let text = std::fs::read_to_string(&calls).context("could not read the calls")?;
            let cwd = cwd
                .canonicalize()
                .context("could not open the working folder")?;
            let replayed = replay(&text, &cwd);
            if json {
                serde_json::to_string_pretty(&replayed)?
            } else {
                format!(
                    "{} calls ({} not read): version 1 asks about {}, version 2 about {}",
                    replayed.calls, replayed.unread, replayed.asks_v1, replayed.asks_v2
                )
            }
        }
        AutoModeCommand::Eval { cases, json } => eval(&cases, json)?,
        AutoModeCommand::Defaults => serde_json::to_string_pretty(&AutoModeLists::defaults())?,
        AutoModeCommand::Config => {
            if REMOTE.get().and_then(Option::as_deref).is_some() {
                bail!(
                    "`imperium auto-mode config` reads this machine's files only; it does not take --remote"
                );
            }
            let settings = imperium_config::load(&Paths::from_env()?, None, std::env::vars())
                .context("could not read your configuration")?
                .settings()
                .context("your configuration is not valid")?;
            serde_json::to_string_pretty(&EffectiveConfig::of(&settings.permissions.auto))?
        }
    };
    println!("{text}");
    Ok(())
}

/// What `imperium auto-mode replay` prints.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
struct Replayed {
    calls: usize,
    /// Lines that are not a shell command or a file call.
    unread: usize,
    asks_v1: usize,
    asks_v2: usize,
}

/// Puts each recorded call through the safety floor and the screen of both versions. The user's
/// own rules and the classifiers play no part.
fn replay(text: &str, cwd: &Path) -> Replayed {
    let slashes = cwd.display().to_string().replace('\\', "/");
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let mut permissions = Permissions::default().with_working_dir(&slashes, true);
    if let Some(home) = &home {
        permissions = permissions.with_home(&home.to_string_lossy().replace('\\', "/"));
    }
    permissions.set_mode(PermissionMode::Auto);
    let scope = Scope {
        folders: Folders::new([cwd], true),
        cwd: cwd.to_path_buf(),
        home: home.map(Into::into),
        local: true,
    };
    let mut replayed = Replayed::default();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let Some((kind, tool, target)) = recorded(line, &slashes) else {
            replayed.unread += 1;
            continue;
        };
        let held =
            |second| held_without_classifier(&permissions, &scope, kind, &tool, &target, second);
        replayed.calls += 1;
        replayed.asks_v1 += usize::from(held(false));
        replayed.asks_v2 += usize::from(held(true));
    }
    replayed
}

/// One recorded call; a relative path is taken from the working folder.
fn recorded(line: &str, cwd: &str) -> Option<(CallKind, String, Target)> {
    let call: serde_json::Value = serde_json::from_str(line).ok()?;
    let tool = call.get("tool")?.as_str()?.to_string();
    let input = call.get("input")?;
    if let Some(command) = input.get("command").and_then(serde_json::Value::as_str) {
        let target = Target::Command(command.to_string());
        return Some((CallKind::Execute, tool, target));
    }
    let path = input.get("path")?.as_str()?;
    let kind = match tool.as_str() {
        "read_file" => CallKind::Read,
        "write_file" | "edit_file" => CallKind::Edit,
        _ => return None,
    };
    let absolute = if Path::new(path).is_absolute() {
        path.to_string()
    } else {
        format!("{cwd}/{path}")
    };
    let target = Target::Path {
        absolute,
        relative: None,
    };
    Some((kind, tool, target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replay_counts_the_asks_of_both_versions() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        std::fs::write(cwd.join("requirements.txt"), "serde==1\n").unwrap();
        let calls = concat!(
            r#"{"tool":"run_command","input":{"command":"pip install -r requirements.txt"}}"#,
            "\n",
            r#"{"tool":"run_command","input":{"command":"npm publish"}}"#,
            "\n",
            r#"{"tool":"run_command","input":{"command":"npm run build"}}"#,
            "\nnot json\n",
        );
        let expected = Replayed {
            calls: 3,
            unread: 1,
            asks_v1: 2,
            asks_v2: 1,
        };
        assert_eq!(replay(calls, &cwd), expected);
    }

    #[test]
    fn the_configuration_is_printed_with_the_defaults_spliced_in() {
        let settings = AutoPermissionSettings {
            classifier: AutoClassifier::V2,
            hard_deny: vec!["$defaults".into(), "mine: never this".into()],
            allow: Vec::new(),
            ..Default::default()
        };
        let printed = serde_json::to_value(EffectiveConfig::of(&settings)).unwrap();
        assert_eq!(printed["classifier"], "v2");
        assert_eq!(printed["classify_all_shell"], false);
        let hard = printed["hard_deny"].as_array().unwrap();
        assert!(hard.len() > 1);
        assert_eq!(hard.last().unwrap(), "mine: never this");
        assert!(!hard.iter().any(|entry| entry == "$defaults"));
        assert!(printed["allow"].as_array().unwrap().is_empty());
        assert!(!printed["environment"].as_array().unwrap().is_empty());
    }
}
