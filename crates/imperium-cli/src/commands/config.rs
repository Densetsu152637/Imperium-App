//! `imperium config`: explain, set, unset and undo configuration.

use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::Subcommand;
use imperium_config::Paths;

use crate::{changes, settings};

mod sharing;

#[derive(Debug, Subcommand)]
pub(crate) enum ConfigCommand {
    /// Show a setting's effective value and which layer set it.
    #[command(visible_alias = "get")]
    Explain {
        /// Dotted key, for example `daemon.port`.
        key: String,
        /// Include the project layers of this directory.
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Set a setting in your config file, such as `imperium config set policy.personality
    /// luxion`. Keys are those in the desktop Settings window (docs/10-configuration.md). With a
    /// daemon running the change goes through it, so settings it applies at once take effect.
    Set {
        /// Dotted key, for example `policy.personality`.
        key: String,
        /// The value; several for a list setting.
        #[arg(required = true, num_args = 1..)]
        value: Vec<String>,
    },
    /// Remove a setting from your config file, so its default applies.
    Unset {
        /// Dotted key, for example `policy.personality`.
        key: String,
    },
    /// List the changes agents made to the app config (model cards, installed and removed
    /// mods, plugins, and skills), newest first.
    Changes,
    /// Write your shareable settings as text.
    Export {
        #[arg(short = 'o', long, value_name = "FILE")]
        output: Option<std::path::PathBuf>,
    },
    /// Turn exported settings into proposals for you to accept.
    Import { file: std::path::PathBuf },
    /// List the proposals waiting for your yes.
    Proposals,
    /// Accept a proposal.
    Accept { id: String },
    /// Decline a proposal.
    Decline { id: String },
    /// Undo a change listed by `imperium config changes`.
    Undo { id: u64 },
}

/// Runs one `imperium config` subcommand.
pub(crate) fn run(command: ConfigCommand) -> anyhow::Result<()> {
    match command {
        ConfigCommand::Explain { key, project } => explain(&key, project),
        ConfigCommand::Set { key, value } => settings::set(&key, value),
        ConfigCommand::Unset { key } => settings::unset(&key),
        ConfigCommand::Changes => changes::list(),
        ConfigCommand::Undo { id } => changes::undo(id),
        ConfigCommand::Export { output } => sharing::export(output),
        ConfigCommand::Import { file } => sharing::import(&file),
        ConfigCommand::Proposals => sharing::proposals(),
        ConfigCommand::Accept { id } => sharing::accept(id),
        ConfigCommand::Decline { id } => sharing::decline(id),
    }
}

fn explain(key: &str, project: Option<PathBuf>) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let config = imperium_config::load(&paths, project.as_deref(), std::env::vars())?;
    for warning in config.warnings() {
        eprintln!("note: {warning}");
    }
    if let Some(project) = &project {
        // The project's own file is not a layer; this is what it narrows.
        let narrowed =
            imperium_config::EnvironmentConfig::load(project, "project").apply(&config.settings()?);
        for line in &narrowed.applied {
            println!("project file applies: {line}");
        }
        for line in &narrowed.refused {
            println!("project file refused: {line}");
        }
    }
    // `explain` is how a refused setting is traced, so it answers when the settings are invalid too.
    if let Ok(settings) = config.settings()
        && let Some(team) = imperium_config::team_explain(paths.config_dir(), &settings, key)
    {
        println!("{team}");
        if config.explain(key).is_none() {
            return Ok(());
        }
    }
    let Some(explained) = config.explain(key) else {
        bail!("{key} is not set");
    };
    match explained.source {
        Some(source) => println!(
            "{key} = {}
  set by {source}",
            explained.value
        ),
        None => {
            let section =
                toml::to_string(explained.value).context("could not format the section")?;
            println!(
                "[{key}]
{section}(a section; explain a key inside it to see its source)"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::ConfigCommand;

    #[derive(Debug, Parser)]
    struct Harness {
        #[command(subcommand)]
        command: ConfigCommand,
    }

    /// `get` is `explain` under another name, so a set, an unset and an unknown key all give the
    /// same output and exit status.
    #[test]
    fn get_parses_as_explain() {
        for rest in [
            &["daemon.port"][..],
            &["policy.personality"],
            &["no.such.key"],
            &["daemon.port", "--project", "project-dir"],
        ] {
            let parse = |verb: &str| {
                let args = ["config", verb].into_iter().chain(rest.iter().copied());
                let parsed = Harness::try_parse_from(args).expect("parses");
                format!("{:?}", parsed.command)
            };
            assert_eq!(parse("get"), parse("explain"), "{rest:?}");
        }
    }
}
