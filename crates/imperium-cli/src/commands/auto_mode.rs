//! `imperium auto-mode`: the rules version 2 of the auto-mode classifier judges by
//! (docs/05-tools-and-isolation.md#classifier-version-2), as JSON. It reads this machine's
//! configuration and changes nothing.

use anyhow::{Context, bail};
use clap::Subcommand;
use imperium_config::{AutoClassifier, AutoModeLists, AutoPermissionSettings, Paths};
use serde::Serialize;

use crate::rpc::REMOTE;

#[derive(Debug, Subcommand)]
pub(crate) enum AutoModeCommand {
    /// Print the built-in rules.
    Defaults,
    /// Print the rules your configuration makes of them, and which version decides.
    Config,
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

/// Runs one `imperium auto-mode` subcommand.
pub(crate) fn run(command: AutoModeCommand) -> anyhow::Result<()> {
    let text = match command {
        AutoModeCommand::Eval { .. } => return super::not_available("auto-mode eval"),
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

#[cfg(test)]
mod tests {
    use super::*;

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
