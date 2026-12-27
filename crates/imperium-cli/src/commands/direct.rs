//! The commands that take no subcommand: `ping`, `chat` and `run`.

use std::time::Instant;

use imperium_protocol::methods::{Ping, PingParams};

use crate::rpc::{block_on, connect, connect_existing};
use std::path::PathBuf;

pub(crate) fn ping() -> anyhow::Result<()> {
    block_on(async {
        let (mut client, url) = connect_existing().await?;
        let sent = Instant::now();
        let pong = client.call::<Ping>(PingParams {}).await?;
        let round_trip = sent.elapsed();
        let daemon = client.daemon();
        println!(
            "{} {} (protocol {}) at {url}: up {:.1} s, round trip {:.2} ms",
            daemon.daemon.name,
            daemon.daemon.version,
            daemon.protocol,
            pong.uptime_ms as f64 / 1000.0,
            round_trip.as_secs_f64() * 1000.0,
        );
        Ok(())
    })
}

/// Runs `imperium chat`. `worktree` is the `--worktree` value: `Some("")` when given with no
/// branch name.
#[allow(clippy::too_many_arguments)]
pub(crate) fn chat(
    env: Option<String>,
    project: Option<PathBuf>,
    model: Option<String>,
    context: bool,
    worktree: Option<String>,
    subfolder: Option<String>,
    read_only: bool,
    show_thinking: bool,
    mode: Option<imperium_protocol::methods::SessionMode>,
) -> anyhow::Result<()> {
    crate::chat::run(
        env,
        project,
        model,
        context,
        worktree.map(|branch| (!branch.is_empty()).then_some(branch)),
        subfolder,
        read_only,
        show_thinking,
        mode,
    )
}

/// Runs `imperium run`: one task through the agent loop, printed as JSON. Exits the process
/// with the run's code when it is not 0.
pub(crate) fn run_eval(args: Box<imperium_cli::eval::RunArgs>) -> anyhow::Result<()> {
    let outcome = block_on(async {
        let (mut client, _) = connect().await?;
        imperium_cli::eval::run(&mut client, *args).await
    })?;
    // A suite run prints Ratio's report (and comparison) as Ratio wrote them.
    if let Some(suite) = outcome.json.get("suite") {
        for text in ["report", "comparison"]
            .iter()
            .filter_map(|k| suite[k].as_str())
        {
            println!("{}", text.trim_end());
        }
    } else if !outcome.json.is_null() {
        println!("{}", serde_json::to_string_pretty(&outcome.json)?);
    }
    std::io::Write::flush(&mut std::io::stdout())?;
    if outcome.code != 0 {
        std::process::exit(outcome.code);
    }
    Ok(())
}
