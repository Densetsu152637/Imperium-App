//! `imperium pool`: pair this computer with another of the user's own on the local network, list
//! the paired ones, see which can be reached, revoke them, and turn worker mode and pooling
//! through the relay on or off. Only in a build with the `pool` feature.

use std::io::Read;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Subcommand, ValueEnum};
use imperium_cli::client::Client;
use imperium_protocol::methods::{
    PoolPairAccept, PoolPairAcceptParams, PoolPairBegin, PoolPairBeginParams, PoolPath, PoolPeer,
    PoolPeers, PoolPeersParams, PoolPeersResult, PoolRelaySet, PoolRelaySetParams, PoolRelayState,
    PoolRelayStatus, PoolRelayStatusParams, PoolRevoke, PoolRevokeParams, PoolRight, PoolStatus,
    PoolStatusParams, PoolStatusResult, PoolUnavailable, PoolWorker, PoolWorkerEnable,
    PoolWorkerEnableParams, PoolWorkerLoad, PoolWorkerMode, PoolWorkerPause, PoolWorkerPauseParams,
    PoolWorkerReport, PoolWorkerState, PoolWorkerStatus, PoolWorkerStatusParams,
};

use crate::rpc::{block_on, connect};

/// How often `imperium pool pair` asks whether its code was used.
const POLL: Duration = Duration::from_secs(1);

/// What `imperium pool relay on` says about the relay, once.
const RELAY_DISCLOSURE: &str = "Pooling through the relay sends the connection between your paired \
     computers through the Imperium relay. The relay cannot read what they send, but it keeps \
     metadata linked to your account: which computers connect, when, and how much. Software on \
     this computer can evade the gates that keep agents from turning this on.";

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
    /// computers must be on the same local network, unless both turned pooling through the relay
    /// on (`imperium pool relay on`).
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
    /// Worker mode: whether this computer answers the paired ones that may send it work.
    Worker {
        #[command(subcommand)]
        command: WorkerCommand,
    },
    /// Pooling through the relay: whether paired computers reach each other when they are not on one network
    Relay {
        #[command(subcommand)]
        command: RelayCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum RelayCommand {
    /// Let this computer pool through the relay. Off until you run this.
    On,
    /// Stop: relayed channels close at once and the local network keeps working.
    Off,
    /// Show whether pooling through the relay is on.
    Status,
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorkerCommand {
    /// Listen for the paired computers. Off until you run this.
    On {
        /// The address and port to listen on (default: as before, or every network interface and a free port).
        #[arg(long)]
        listen: Option<SocketAddr>,
        /// Take work on battery too, or when this computer cannot tell.
        #[arg(long)]
        on_battery: bool,
    },
    /// Stop listening and close the connections.
    Off,
    /// Take no work until resumed; paired computers stay connected.
    Pause,
    /// Take work again.
    Resume,
    /// Show whether worker mode is on and whether this computer takes work now.
    Status,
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
        PoolCommand::Worker { command } => worker(command),
        PoolCommand::Relay { command } => relay(command),
    }
}

fn relay(command: RelayCommand) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let turned_on = matches!(command, RelayCommand::On);
        let state = match command {
            RelayCommand::On | RelayCommand::Off => {
                let params = PoolRelaySetParams { on: turned_on };
                client.call::<PoolRelaySet>(params).await?
            }
            RelayCommand::Status => {
                client
                    .call::<PoolRelayStatus>(PoolRelayStatusParams {})
                    .await?
            }
        };
        println!("{}", relay_text(state, turned_on));
        Ok(())
    })
}

/// What `imperium pool relay` prints; `turned_on` by `relay on`, which adds what the relay keeps.
fn relay_text(state: PoolRelayState, turned_on: bool) -> String {
    if !state.on {
        return "Pooling through the relay is off.".into();
    }
    let mut text = "Pooling through the relay is on.".to_string();
    if turned_on {
        text += &format!("\n{RELAY_DISCLOSURE}");
    }
    if !state.remote_access {
        text += "\nA computer that takes work also needs remote access: run `imperium phone away \
                 on` on it.";
    }
    if state.capped {
        text += &format!("\n{CAPPED}");
    }
    text
}

const CAPPED: &str =
    "The relay's monthly limit is used up; the pool still works on the local network.";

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
    if worker.path == Some(PoolPath::Relay) {
        text += ", through the relay";
    }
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
    if !report.offered_models.is_empty() {
        text += &format!("\n    offered: {}", report.offered_models.join(", "));
    }
    if let Some(free) = report.free_vram_mb {
        text += &format!("\n    free GPU memory: {free} MB");
    }
    if !report.models.is_empty() {
        text += &format!("\n    loaded: {}", report.models.join(", "));
    }
    text
}

fn status() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let status = client.call::<PoolStatus>(PoolStatusParams {}).await?;
        println!("{}", status_text(&status));
        Ok(())
    })
}

/// What `imperium pool status` prints.
fn status_text(status: &PoolStatusResult) -> String {
    let mut lines: Vec<String> = status.workers.iter().map(status_lines).collect();
    if lines.is_empty() {
        lines.push("This computer sends work to no other one.".into());
    }
    if status.relay.is_some_and(|relay| relay.capped) {
        lines.push(CAPPED.into());
    }
    lines.join("\n")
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

fn worker(command: WorkerCommand) -> anyhow::Result<()> {
    block_on(async {
        let (mut client, _) = connect().await?;
        let worker = match command {
            WorkerCommand::On { listen, on_battery } => {
                let params = PoolWorkerEnableParams {
                    enabled: true,
                    listen: listen.map(|listen| listen.to_string()),
                    on_battery: Some(on_battery),
                };
                client.call::<PoolWorkerEnable>(params).await?
            }
            WorkerCommand::Off => {
                let params = PoolWorkerEnableParams {
                    enabled: false,
                    listen: None,
                    on_battery: None,
                };
                client.call::<PoolWorkerEnable>(params).await?
            }
            WorkerCommand::Pause => pause(&mut client, true).await?,
            WorkerCommand::Resume => pause(&mut client, false).await?,
            WorkerCommand::Status => {
                client
                    .call::<PoolWorkerStatus>(PoolWorkerStatusParams {})
                    .await?
            }
        };
        println!("{}", describe(&worker));
        Ok(())
    })
}

async fn pause(client: &mut Client, paused: bool) -> anyhow::Result<PoolWorkerMode> {
    let params = PoolWorkerPauseParams { paused };
    Ok(client.call::<PoolWorkerPause>(params).await?)
}

/// What `imperium pool worker` prints.
fn describe(worker: &PoolWorkerMode) -> String {
    if !worker.enabled {
        return "Worker mode is off: this computer answers no paired computer.".into();
    }
    let now = match worker.unavailable {
        None => "It is free for work.",
        Some(PoolUnavailable::Off) => "It takes no work: worker mode is off.",
        Some(PoolUnavailable::Paused) => "It takes no work: you paused it.",
        Some(PoolUnavailable::Busy) => "It takes no work now: your own work comes first.",
        Some(PoolUnavailable::OnBattery) => {
            "It takes no work on battery (`imperium pool worker on --on-battery` changes that)."
        }
        Some(PoolUnavailable::PowerUnknown) => {
            "It takes no work: it cannot tell whether it runs on battery (`imperium pool worker \
             on --on-battery` takes work anyway)."
        }
    };
    format!(
        "Worker mode is on while Imperium runs here, listening on {}.\n{now}\nThis version can \
         be asked for its status only; it is sent no work yet.",
        worker.addresses.join(", ")
    )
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
    fn worker_mode_is_described_with_the_reason_it_takes_no_work() {
        let mut worker = PoolWorkerMode {
            enabled: false,
            addresses: Vec::new(),
            paused: false,
            on_battery: false,
            unavailable: Some(PoolUnavailable::Off),
        };
        assert!(describe(&worker).starts_with("Worker mode is off"));
        worker.enabled = true;
        worker.addresses = vec!["192.168.1.20:7700".into()];
        worker.unavailable = Some(PoolUnavailable::Busy);
        let text = describe(&worker);
        assert!(text.contains("192.168.1.20:7700"), "{text}");
        assert!(text.contains("your own work comes first"), "{text}");
        worker.unavailable = None;
        assert!(describe(&worker).contains("free for work"));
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
            path: None,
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
            offered_models: Vec::new(),
            free_vram_mb: None,
            profiles: Default::default(),
        });
        assert_eq!(
            status_lines(&worker),
            "a  desk  connected, 0.4 ms away\n    takes no work now: its user is working (busy)\n    \
             a cpu, 16 cores, 65536 MB memory\n    a gpu, 24576 MB\n    loaded: m1, m2"
        );
    }

    #[test]
    fn the_relay_lines_say_what_is_on_and_what_is_still_needed() {
        let mut state = PoolRelayState {
            on: false,
            remote_access: false,
            capped: false,
        };
        assert_eq!(
            relay_text(state, false),
            "Pooling through the relay is off."
        );
        state.on = true;
        let text = relay_text(state, true);
        assert!(
            text.contains("which computers connect, when, and how much"),
            "{text}"
        );
        assert!(text.contains("imperium phone away on"), "{text}");
        let later = relay_text(state, false);
        assert!(!later.contains("how much"), "{later}");
        state.remote_access = true;
        assert_eq!(relay_text(state, false), "Pooling through the relay is on.");
        state.capped = true;
        assert!(relay_text(state, false).contains("monthly limit is used up"));
    }

    #[test]
    fn status_says_a_worker_is_reached_through_the_relay_and_that_the_month_is_used_up() {
        let mut worker = PoolWorker {
            id: "a".into(),
            name: "desk".into(),
            state: PoolWorkerState::Lost,
            last_heard: None,
            round_trip_us: None,
            report: None,
            path: Some(PoolPath::Relay),
        };
        assert_eq!(status_lines(&worker), "a  desk  lost, through the relay");
        worker.path = Some(PoolPath::Lan);
        assert_eq!(status_lines(&worker), "a  desk  lost");

        let mut status = PoolStatusResult {
            workers: vec![worker],
            relay: Some(PoolRelayState {
                on: true,
                remote_access: false,
                capped: true,
            }),
        };
        let text = status_text(&status);
        assert!(text.starts_with("a  desk  lost\n"), "{text}");
        assert!(text.contains("monthly limit is used up"), "{text}");
        assert!(text.contains("still works on the local network"), "{text}");
        status.relay = None;
        assert_eq!(status_text(&status), "a  desk  lost");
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
        assert!(parse(&[
            "imperium",
            "pool",
            "worker",
            "on",
            "--listen",
            "192.168.1.20:7700",
            "--on-battery"
        ]));
        assert!(!parse(&["imperium", "pool", "worker"]));
        for command in ["on", "off", "status"] {
            assert!(parse(&["imperium", "pool", "relay", command]));
        }
        assert!(!parse(&["imperium", "pool", "relay"]));
    }
}
