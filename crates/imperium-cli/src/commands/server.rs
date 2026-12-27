//! `imperium server`: facts about this machine's server daemon.

use std::io::IsTerminal;

use clap::Subcommand;

use anyhow::bail;
use imperium_protocol::methods::{HandoverDecide, HandoverDecideParams};

use crate::commands::phone::{self, PhoneCommand};
use crate::rpc::{REMOTE, block_on, connect_existing};
use crate::server;

#[derive(Debug, Subcommand)]
pub(crate) enum ServerCommand {
    /// Show where this machine's server daemon listens: the socket folder, and whether its
    /// endpoint file is there. Reads this machine's files only (so not with --remote); starts
    /// nothing.
    Info,
    /// Settle conversations handed to this server, from its own shell (not with --remote).
    Handover {
        #[command(subcommand)]
        command: HandoverCommand,
    },
    /// Pair a phone with this server, from its own shell (not with --remote). The phone listener
    /// (`phone.bind`) must be on in the server's configuration file.
    PhonePair {
        /// Show a QR code for the phone app.
        #[arg(long)]
        qr: bool,
        /// The wss:// or https:// address the phone reaches this server at.
        #[arg(long, requires = "qr")]
        url: Option<String>,
        /// What the phone may do, comma separated (default read,approve).
        #[arg(long, value_delimiter = ',')]
        scopes: Vec<String>,
    },
    /// List the phones paired with this server.
    PhoneList,
    /// Unpair a phone from this server.
    PhoneUnpair { id: String },
}

#[derive(Debug, Subcommand)]
pub(crate) enum HandoverCommand {
    /// Show the hand-over records.
    List,
    /// Go on with a handed-over conversation here, as a branch with a new id.
    Keep {
        /// The id `list` shows, or `all` after a restore from a backup.
        id: String,
    },
    /// Erase a handed-over conversation here, after typing its id again.
    Erase { id: String },
}

/// Over the local socket only: the daemon refuses every other caller.
fn handover(command: HandoverCommand) -> anyhow::Result<()> {
    if REMOTE.get().and_then(Option::as_deref).is_some() {
        bail!(
            "`imperium server handover` runs in the server's own shell; it does not take --remote"
        );
    }
    let (choice, session_id) = match command {
        HandoverCommand::List => ("list", "all".to_string()),
        HandoverCommand::Keep { id } => ("keep", id),
        HandoverCommand::Erase { id } => {
            println!(
                "Erasing {id} deletes the conversation on this server. What it did that has not \
                 gone back, the files in its own workspace included, is lost. Type the id to erase:"
            );
            let mut typed = String::new();
            std::io::stdin().read_line(&mut typed)?;
            if typed.trim() != id {
                bail!("that is not the id; nothing was erased");
            }
            ("erase", id)
        }
    };
    block_on(async {
        let (mut client, _) = connect_existing().await?;
        let status = client
            .call::<HandoverDecide>(HandoverDecideParams {
                session_id,
                choice: choice.to_string(),
            })
            .await?;
        if choice == "list" {
            for line in status.unreturned {
                println!("{line}");
            }
        } else {
            println!("done");
        }
        Ok(())
    })
}

/// The phone commands of this server's operator: the daemon refuses every other caller.
fn phones(command: PhoneCommand) -> anyhow::Result<()> {
    if REMOTE.get().and_then(Option::as_deref).is_some() {
        bail!("pairing with a server runs in its own shell; it does not take --remote");
    }
    // The code is for the operator's eyes only: never into a file, a pipe or an agent's capture.
    if matches!(command, PhoneCommand::Pair { .. }) && !std::io::stdout().is_terminal() {
        bail!("the pairing code is shown only in a terminal");
    }
    phone::run(command)
}

/// Runs one `imperium server` subcommand.
pub(crate) fn run(command: ServerCommand) -> anyhow::Result<()> {
    match command {
        ServerCommand::Info => {
            if REMOTE.get().and_then(Option::as_deref).is_some() {
                bail!(
                    "`imperium server info` reads this machine's files only; it does not take --remote"
                );
            }
            server::info()
        }
        ServerCommand::Handover { command } => handover(command),
        ServerCommand::PhonePair { qr, url, scopes } => phones(PhoneCommand::Pair {
            new_certificate: false,
            qr,
            url,
            trust: None,
            scopes,
        }),
        ServerCommand::PhoneList => phones(PhoneCommand::Devices),
        ServerCommand::PhoneUnpair { id } => phones(PhoneCommand::Revoke { id }),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: ServerCommand,
    }

    #[test]
    fn the_operator_pairs_lists_and_unpairs_from_one_shell() {
        for args in [
            vec!["server", "phone-pair", "--scopes", "read,approve"],
            vec!["server", "phone-list"],
            vec!["server", "phone-unpair", "p1"],
        ] {
            assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
        }
    }
}
