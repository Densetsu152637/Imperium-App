//! `imperium signing`: the signers you have named.

use clap::Subcommand;
use imperium_protocol::methods::{SigningPin, SigningPinEntry, SigningPins, SigningPinsParams};

use crate::rpc::{block_on, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum SigningCommand {
    /// Name a signer's fingerprint; an empty name removes it.
    Pin { fingerprint: String, name: String },
    /// List the named signers.
    Pins,
}

/// Runs one `imperium signing` subcommand.
pub(crate) fn run(command: SigningCommand) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        match command {
            SigningCommand::Pin { fingerprint, name } => {
                client
                    .call::<SigningPin>(SigningPinEntry { fingerprint, name })
                    .await?;
                println!("Saved.");
            }
            SigningCommand::Pins => {
                let listed = client.call::<SigningPins>(SigningPinsParams {}).await?;
                if listed.pins.is_empty() {
                    println!("No signers are named.");
                }
                for pin in listed.pins {
                    println!("{}  {}", pin.fingerprint, pin.name);
                }
            }
        }
        Ok(())
    })
}
