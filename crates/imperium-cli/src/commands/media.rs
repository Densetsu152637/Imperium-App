//! `imperium media`: the local speech and media sidecar.

use clap::Subcommand;
use imperium_protocol::methods::{MediaSetup, MediaSetupParams, MediaSetupResult};

use crate::rpc::{block_on, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum MediaCommand {
    /// Set up the local media sidecar; asks first.
    Setup {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Whether the local media sidecar is set up; downloads nothing.
    Status,
}

/// Runs one `imperium media` subcommand.
pub(crate) fn run(command: MediaCommand) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let status = client
            .call::<MediaSetup>(MediaSetupParams { consent: false })
            .await?;
        print(&status);
        let MediaCommand::Setup { yes } = command else {
            return Ok(());
        };
        if status.ready {
            return Ok(());
        }
        if !crate::vllm::confirm("Set up the media sidecar?", yes)? {
            println!("Nothing was downloaded.");
            return Ok(());
        }
        println!("Setting up; this can take a few minutes.");
        print(
            &client
                .call::<MediaSetup>(MediaSetupParams { consent: true })
                .await?,
        );
        Ok(())
    })
}

fn print(status: &MediaSetupResult) {
    if let Some(message) = &status.message {
        println!("{message}");
    }
}
