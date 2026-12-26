//! `imperium pool`: pair this computer with another of the user's own on the local network, list
//! the paired ones, see which can be reached, and revoke them. Only in a build with the `pool`
//! feature.

use std::io::Read;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Subcommand, ValueEnum};
use imperium_cli::client::Client;
use imperium_protocol::methods::{
    PoolPairAccept, PoolPairAcceptParams, PoolPairBegin, PoolPairBeginParams, PoolPeer, PoolPeers,
    PoolPeersParams, PoolPeersResult, PoolRevoke, PoolRevokeParams, PoolRight, PoolStatus,
    PoolStatusParams, PoolWorker, PoolWorkerLoad, PoolWorkerReport, PoolWorkerState,
};

use crate::rpc::{block_on, connect};

/// How often `imperium pool pair` asks whether its code was used.
const POLL: Duration = Duration::from_secs(1);

/// One of a pairing's two rights, as this computer holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Right {
    /// This computer takes work from the other one.
    Serves,
    /// This computer sends work to the other one.
    Uses,
}

#[derive(Debug, Subcommand)]
pub(crate) enum PoolCommand {
    /// Without a code: show one, on the computer that will take work, and wait for it to be used.
    /// With the code: enter it, on the computer that will send work.
    ///
    /// A pairing goes one way. For the other direction, pair again the other way round. Both
    /// computers must be on the same local network.
    Pair {
        /// The code the other computer shows; `-` reads it from standard input.
        code: Option<String>,
        /// The address and port to wait on (default: every network interface, a free port).
        #[arg(long, conflicts_with = "code")]
        listen: Option<SocketAddr>,
    },
    /// List paired computers.
    Peers,
    /// Show the computers this one sends work to: whether each is connected, and what it reports.
    Status,
    /// Take back a pairing: both directions, or the one named with --right.
    Revoke {
        /// The computer's id, as `imperium pool peers` lists it.
        id: String,
        #[arg(long, value_enum)]
        right: Option<Right>,
    },
}

/// Runs one `imperium pool` subcommand.
pub(crate) fn run(command: PoolCommand) -> anyhow::Result<()> {
    match command {
        PoolCommand::Pair {
            code: Some(code), ..
        } => enter(code),
        PoolCommand::Pair { code: None, listen } => show(listen),
        PoolCommand::Peers => peers(),
        PoolCommand::Status => status(),
        PoolCommand::Revoke { id, right } => revoke(id, right),
    }
}

/// Shows a code and stays until it is used or expires: the daemon this command may have started
/// waits for the other computer only while a client is connected.
fn show(listen: Option<SocketAddr>) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let before = list(&mut client).await?.peers;
        let offer = client
            .call::<PoolPairBegin>(PoolPairBeginParams {
                listen: listen.map(|listen| listen.to_string()),
            })
            .await?;
        println!(
            "On the computer that will send work to this one, run:\n\n    imperium pool pair \
             {}\n\nThe code works once and expires in {} minutes. Show it to nobody else: whoever \
             enters it is paired.\nWaiting on {} (Ctrl+C stops waiting).",
            offer.code,
            offer.expires_in_s / 60,
            offer.addresses.join(", ")
        );
        // The code is used up just before the pairing is recorded, so look once more after that.
        let mut over = false;
        loop {
            tokio::time::sleep(POLL).await;
            let now = list(&mut client).await?;
            if let Some(peer) = newly_paired(&before, &now.peers) {
                println!("Paired: {} ({}) can send work here.", peer.name, peer.id);
                return Ok(());
            }
            if over {
                bail!("the code was not used in time, or another one replaced it");
            }
            over = !now.pairing_open;
        }
    })
}

/// The computer in `now` that may send work here since a pairing that is not in `before`.
fn newly_paired<'a>(before: &[PoolPeer], now: &'a [PoolPeer]) -> Option<&'a PoolPeer> {
    now.iter().find(|peer| {
        peer.serves
            && !before
                .iter()
                .any(|old| old.id == peer.id && old.serves && old.paired_at == peer.paired_at)
    })
}

fn enter(code: String) -> anyhow::Result<()> {
    let code = if code == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("could not read the code from standard input")?;
        text
    } else {
        code
    };
    block_on(async {
        let (mut client, _) = connect().await?;
        let peer = client
            .call::<PoolPairAccept>(PoolPairAcceptParams { code })
            .await?
            .peer;
        println!(
            "Paired: this computer can send work to {} ({}).",
            peer.name, peer.id
        );
        Ok(())
    })
}

async fn list(client: &mut Client) -> anyhow::Result<PoolPeersResult> {
    Ok(client.call::<PoolPeers>(PoolPeersParams {}).await?)
}

/// One line of `imperium pool peers`.
fn line(peer: &PoolPeer) -> String {
    let rights = match (peer.serves, peer.uses) {
        (true, true) => "sends work here and takes work from here",
        (true, false) => "sends work here",
        (false, true) => "takes work from here",
        (false, false) => "no rights",
    };
    let connected = if peer.connected {
        "connected"
    } else {
        "not connected"
    };
    format!(
        "{}  {}  ({rights}; {connected}; paired {})",
        peer.id, peer.name, peer.paired_at
    )
}

fn peers() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let peers = list(&mut client).await?.peers;
        if peers.is_empty() {
            println!("No computers are paired.");
        }
        for peer in &peers {
            println!("{}", line(peer));
        }
        Ok(())
    })
}

/// What `imperium pool status` prints for one computer.
fn status_lines(worker: &PoolWorker) -> String {
    let state = match worker.state {
        PoolWorkerState::Connecting => "connecting",
        PoolWorkerState::Connected => "connected",
        PoolWorkerState::Lost => "lost",
    };
    let mut text = format!("{}  {}  {state}", worker.id, worker.name);
    if let Some(us) = worker.round_trip_us {
        text += &format!(", {:.1} ms away", f64::from(us) / 1000.0);
    }
    if worker.state != PoolWorkerState::Connected {
        if let Some(at) = &worker.last_heard {
            text += &format!(", last heard {at}");
        }
        return text;
    }
    match &worker.report {
        Some(report) => text += &report_lines(report),
        None => text += "\n    has not said what it has or whether it takes work",
    }
    text
}

fn report_lines(report: &PoolWorkerReport) -> String {
    let load = match report.load {
        PoolWorkerLoad::Quiet => "quiet",
        PoolWorkerLoad::Busy => "busy",
        PoolWorkerLoad::Saturated => "saturated",
    };
    let available = match (report.available, &report.reason) {
        (true, _) => "takes work".to_string(),
        (false, Some(reason)) => format!("takes no work now: {reason}"),
        (false, None) => "takes no work now".to_string(),
    };
    let mut text = format!(
        "\n    {available} ({load})\n    {}, {} cores, {} MB memory",
        report.cpu, report.cpu_cores, report.memory_mb
    );
    for gpu in &report.gpus {
        text += &format!("\n    {}, {} MB", gpu.name, gpu.memory_mb);
    }
    if !report.models.is_empty() {
        text += &format!("\n    loaded: {}", report.models.join(", "));
    }
    text
}

fn status() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let workers = client
            .call::<PoolStatus>(PoolStatusParams {})
            .await?
            .workers;
        if workers.is_empty() {
            println!("This computer sends work to no other one.");
        }
        for worker in &workers {
            println!("{}", status_lines(worker));
        }
        Ok(())
    })
}

fn revoke(id: String, right: Option<Right>) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let result = client
            .call::<PoolRevoke>(PoolRevokeParams {
                id: id.clone(),
                right: right.map(|right| match right {
                    Right::Serves => PoolRight::Serves,
                    Right::Uses => PoolRight::Uses,
                }),
            })
            .await?;
        if !result.found {
            bail!("{id} is not paired, or does not have that right");
        }
        println!("Revoked {id}.");
        if !result.peer_told {
            println!(
                "The other computer was not connected, so it still lists the pairing. This one \
                 no longer honours it; revoke it there too."
            );
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use imperium_protocol::methods::PoolWorkerGpu;

    use super::*;
    use crate::cli::Cli;

    fn peer(id: &str, serves: bool, paired_at: &str) -> PoolPeer {
        PoolPeer {
            id: id.into(),
            name: "desk".into(),
            serves,
            uses: !serves,
            connected: true,
            paired_at: paired_at.into(),
        }
    }

    #[test]
    fn waiting_ends_for_a_new_pairing_and_for_one_made_again() {
        let old = [peer("a", true, "1"), peer("b", false, "1")];
        assert_eq!(newly_paired(&old, &old), None);
        for now in [
            peer("c", true, "2"),
            peer("a", true, "2"),
            peer("b", true, "2"),
        ] {
            assert_eq!(newly_paired(&old, std::slice::from_ref(&now)), Some(&now));
        }
        assert_eq!(newly_paired(&old, &[peer("c", false, "2")]), None);
    }

    #[test]
    fn a_peers_line_says_which_way_the_work_goes() {
        assert_eq!(
            line(&peer("a", true, "today")),
            "a  desk  (sends work here; connected; paired today)"
        );
        assert!(line(&peer("a", false, "today")).contains("takes work from here"));
    }

    #[test]
    fn a_workers_lines_say_whether_it_is_there_and_what_it_reports() {
        let mut worker = PoolWorker {
            id: "a".into(),
            name: "desk".into(),
            state: PoolWorkerState::Lost,
            last_heard: Some("today".into()),
            round_trip_us: None,
            report: None,
        };
        assert_eq!(status_lines(&worker), "a  desk  lost, last heard today");
        worker.state = PoolWorkerState::Connected;
        worker.round_trip_us = Some(420);
        assert_eq!(
            status_lines(&worker),
            "a  desk  connected, 0.4 ms away\n    has not said what it has or whether it takes work"
        );
        worker.report = Some(PoolWorkerReport {
            cpu: "a cpu".into(),
            cpu_cores: 16,
            memory_mb: 65_536,
            gpus: vec![PoolWorkerGpu {
                name: "a gpu".into(),
                memory_mb: 24_576,
            }],
            models: vec!["m1".into(), "m2".into()],
            load: PoolWorkerLoad::Busy,
            available: false,
            reason: Some("its user is working".into()),
        });
        assert_eq!(
            status_lines(&worker),
            "a  desk  connected, 0.4 ms away\n    takes no work now: its user is working (busy)\n    \
             a cpu, 16 cores, 65536 MB memory\n    a gpu, 24576 MB\n    loaded: m1, m2"
        );
    }

    #[test]
    fn a_code_and_an_address_to_wait_on_exclude_each_other() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).is_ok();
        assert!(parse(&["imperium", "pool", "pair"]));
        assert!(parse(&["imperium", "pool", "pair", "-"]));
        assert!(parse(&["imperium", "pool", "status"]));
        assert!(parse(&[
            "imperium",
            "pool",
            "pair",
            "--listen",
            "192.168.1.20:7700"
        ]));
        assert!(!parse(&[
            "imperium",
            "pool",
            "pair",
            "x",
            "--listen",
            "192.168.1.20:7700"
        ]));
        assert!(parse(&[
            "imperium", "pool", "revoke", "a", "--right", "serves"
        ]));
    }
}
