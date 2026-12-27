//! `imperium team`: the settings a team shares through a Git repository.

use clap::Subcommand;
use imperium_protocol::methods::{
    TeamBind, TeamBindParams, TeamIgnore, TeamIgnoreParams, TeamJoin, TeamJoinParams, TeamLeave,
    TeamPull, TeamPush, TeamPushParams, TeamStatus, TeamStatusParams, TeamStatusResult,
};

use crate::rpc::{block_on, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum TeamCommand {
    /// Join the team whose repository is at a URL.
    Join { url: String },
    /// Accept the team's pending changes.
    Accept,
    /// Leave the team.
    Leave,
    /// Bind one of the team's environment templates to folders on this computer.
    Bind {
        template: String,
        /// A folder of the template and where it is here; repeat for each.
        #[arg(long = "folder", value_name = "NAME=PATH")]
        folders: Vec<String>,
    },
    /// Publish your changes to the team.
    Push {
        #[arg(short, long)]
        message: String,
        /// Show what would be published without publishing it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Turn a team rule off on this computer (see `status` for the rules).
    Ignore(RuleArgs),
    /// Turn an ignored team rule back on.
    Unignore(RuleArgs),
    /// Fetch the team's changes.
    Pull,
    /// Show the team, its rules and notices.
    Status {
        #[arg(long)]
        json: bool,
    },
}

/// A team rule, written as `status` lists it.
#[derive(Debug, clap::Args)]
pub(crate) struct RuleArgs {
    /// `rules` or `lists`.
    spelling: String,
    /// `allow`, `ask` or `deny`.
    action: String,
    tool: String,
    #[arg(default_value = "")]
    pattern: String,
}

impl RuleArgs {
    fn params(self, ignored: bool) -> TeamIgnoreParams {
        TeamIgnoreParams {
            spelling: self.spelling,
            tool: self.tool,
            pattern: self.pattern,
            action: self.action,
            ignored,
        }
    }
}

/// Runs one `imperium team` subcommand.
pub(crate) fn run(command: TeamCommand) -> anyhow::Result<()> {
    if matches!(command, TeamCommand::Accept) {
        return super::not_available("team");
    }
    block_on(async {
        let (mut client, _) = connect().await?;
        let none = TeamStatusParams {};
        match command {
            TeamCommand::Join { url } => {
                let status = client.call::<TeamJoin>(TeamJoinParams { url }).await?;
                show(&status, false)
            }
            TeamCommand::Push { message, dry_run } => {
                let params = |dry_run| TeamPushParams {
                    message: message.clone(),
                    dry_run,
                };
                // The diff is shown before anything is published.
                let planned = client.call::<TeamPush>(params(true)).await?;
                if planned.diff.is_empty() {
                    println!("Nothing to publish.");
                    return Ok(());
                }
                print!("{}", planned.diff);
                if !dry_run {
                    let pushed = client.call::<TeamPush>(params(false)).await?;
                    if let Some(commit) = pushed.commit {
                        println!("Published commit {commit}.");
                    }
                }
                Ok(())
            }
            TeamCommand::Ignore(rule) => {
                client.call::<TeamIgnore>(rule.params(true)).await?;
                Ok(())
            }
            TeamCommand::Unignore(rule) => {
                client.call::<TeamIgnore>(rule.params(false)).await?;
                Ok(())
            }
            TeamCommand::Pull => show(&client.call::<TeamPull>(none).await?, false),
            TeamCommand::Status { json } => show(&client.call::<TeamStatus>(none).await?, json),
            TeamCommand::Bind { template, folders } => {
                let folders = folders
                    .iter()
                    .map(|given| {
                        let (name, path) = given
                            .split_once('=')
                            .ok_or_else(|| anyhow::anyhow!("--folder takes NAME=PATH"))?;
                        let path = std::path::absolute(path)?;
                        Ok((name.to_string(), path.display().to_string()))
                    })
                    .collect::<anyhow::Result<_>>()?;
                let made = client
                    .call::<TeamBind>(TeamBindParams { template, folders })
                    .await?;
                println!("Made environment {}.", made.environment_id);
                Ok(())
            }
            _ => {
                client.call::<TeamLeave>(none).await?;
                println!("Left the team.");
                Ok(())
            }
        }
    })
}

fn show(status: &TeamStatusResult, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(status)?);
    } else if status.joined {
        println!(
            "Team {} at {}, commit {}",
            status.name.as_deref().unwrap_or_default(),
            status.url.as_deref().unwrap_or_default(),
            status.commit.as_deref().unwrap_or_default(),
        );
        for rule in &status.rules {
            let state = match (rule.ignored, rule.accepted) {
                (true, _) => "ignored",
                (false, false) => "not accepted",
                (false, true) => "in force",
            };
            println!(
                "{} {} {}({}): {state}",
                rule.spelling, rule.action, rule.tool, rule.pattern
            );
        }
        for notice in &status.notices {
            println!("{notice}");
        }
    } else {
        println!("Not in a team.");
    }
    Ok(())
}
