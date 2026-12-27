//! `imperium phone`: paired phones.

use clap::{Subcommand, ValueEnum};

use crate::phone;

/// How the phone recognises this computer, when not by its pinned key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Trust {
    /// By a publicly trusted certificate, for *.ts.net addresses only.
    System,
}

#[derive(Debug, Subcommand)]
pub(crate) enum PhoneCommand {
    /// Show a one-time code for pairing a phone.
    Pair {
        /// Make a new key and certificate for the phone listener first (phone.allow_lan): every
        /// paired phone must pair again.
        #[arg(long)]
        new_certificate: bool,
        /// Show a QR code for the phone app, with the address, the key and the code.
        #[arg(long)]
        qr: bool,
        /// The wss:// or https:// address the phone reaches this computer at (default:
        /// phone.public_url, then the phone listener's own address).
        #[arg(long, requires = "qr")]
        url: Option<String>,
        /// Let the phone trust a publicly trusted certificate instead of pinning this computer's
        /// key: only for the *.ts.net address of `tailscale serve`.
        #[arg(long, requires = "qr", value_enum)]
        trust: Option<Trust>,
        /// What the phone may do, comma separated (default read,approve). `interact` lets it
        /// drive agents, `resume` lets it resume agents and start their suggestions; both are
        /// paired with --qr only.
        #[arg(long, value_delimiter = ',')]
        scopes: Vec<String>,
    },
    /// Remote access through the relay: off unless you turn it on.
    Away {
        #[command(subcommand)]
        command: AwayCommand,
    },
    /// List paired phones.
    Devices,
    /// Unpair a phone.
    Revoke { id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
pub(crate) enum AwayCommand {
    /// Let paired phones reach this computer through the relay.
    On,
    /// Close the relay link.
    Off,
    /// Say whether remote access is on.
    Status,
}

/// Runs one `imperium phone` subcommand.
pub(crate) fn run(command: PhoneCommand) -> anyhow::Result<()> {
    match command {
        PhoneCommand::Pair {
            new_certificate,
            qr,
            url,
            trust,
            scopes,
        } => phone::pair(
            new_certificate,
            qr.then(|| phone::QrRequest {
                url,
                system_trust: trust == Some(Trust::System),
            }),
            scopes,
        ),
        PhoneCommand::Away { command } => phone::away(command),
        PhoneCommand::Devices => phone::devices(),
        PhoneCommand::Revoke { id } => phone::revoke(id),
    }
}
