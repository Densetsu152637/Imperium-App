//! The local daemon around a swap: snapshot, stop, start and health check.

use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use imperium_cli::client::launch::Launch;
use imperium_config::Paths;
use imperium_protocol::methods::{Shutdown, ShutdownParams, SystemHandoff, SystemHandoffParams};

use crate::rpc::{block_on, connect_existing};

/// How long a new daemon has to answer the handshake, the protocol-version call.
const HEALTHY_WITHIN: Duration = Duration::from_secs(60);
/// How long a daemon has to stop.
const STOPPED_WITHIN: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(200);

/// What an update does with the daemon.
pub(super) trait Daemon {
    fn running(&mut self) -> bool;
    /// Writes the snapshot the next daemon restores from.
    fn handoff(&mut self) -> anyhow::Result<()>;
    fn stop(&mut self) -> anyhow::Result<()>;
    /// Starts the daemon installed in `dir` and returns once it answers. On failure nothing this
    /// call started is left running.
    fn start(&mut self, dir: &Path) -> anyhow::Result<()>;
}

pub(super) struct Local {
    paths: Paths,
}

impl Local {
    pub(super) fn new(paths: Paths) -> Self {
        Self { paths }
    }
}

/// What the restart will not bring back by itself, read from the snapshot. A snapshot that cannot
/// be read says nothing: it is the daemon that restores from it.
fn notes(snapshot: &Path) -> Vec<String> {
    let Some(value) = std::fs::read(snapshot)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return Vec::new();
    };
    let list = |key: &str| value[key].as_array().cloned().unwrap_or_default();
    let mut lines = Vec::new();
    for session in list("sessions") {
        let count = |key: &str| session[key].as_u64().unwrap_or(0);
        let (commands, terminals) = (count("lost_background_commands"), count("lost_terminals"));
        if commands + terminals > 0 {
            lines.push(format!(
                "Session {}: {commands} background command(s) and {terminals} terminal(s) \
                 will be lost.",
                session["session_id"].as_str().unwrap_or("?")
            ));
        }
    }
    for client in list("mcp_clients") {
        // A client names itself: keep control characters off the terminal.
        let label: String = client
            .as_str()
            .unwrap_or("?")
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        lines.push(format!("MCP client that has to reconnect: {label}"));
    }
    lines
}

fn answers() -> bool {
    block_on(async { connect_existing().await.map(drop) }).is_ok()
}

impl Daemon for Local {
    fn running(&mut self) -> bool {
        answers()
    }

    fn handoff(&mut self) -> anyhow::Result<()> {
        block_on(async {
            let (mut client, _) = connect_existing().await?;
            let written = client.call::<SystemHandoff>(SystemHandoffParams {}).await?;
            for line in notes(Path::new(&written.snapshot)) {
                eprintln!("{line}");
            }
            Ok(())
        })
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        block_on(async {
            let (mut client, _) = connect_existing().await?;
            client.call::<Shutdown>(ShutdownParams {}).await?;
            Ok(())
        })?;
        let deadline = Instant::now() + STOPPED_WITHIN;
        while self.paths.daemon_endpoint_file().is_file() {
            if Instant::now() >= deadline {
                bail!("imperium-core did not stop");
            }
            std::thread::sleep(POLL);
        }
        Ok(())
    }

    fn start(&mut self, dir: &Path) -> anyhow::Result<()> {
        // By path, not from `current_exe`: the running program has been renamed aside.
        let program = dir.join(format!("imperium-core{}", std::env::consts::EXE_SUFFIX));
        // Started as every client starts it, but kept running without one.
        let mut launch = Launch::shared(program.clone(), None);
        launch.args.clear();
        launch.log = Some(self.paths.data_dir().join("imperium-core.log"));
        let mut child = launch
            .spawn_child()
            .with_context(|| format!("could not start {}", program.display()))?;
        let result = wait_healthy(&self.paths, &mut child);
        if result.is_err() {
            // Ours alone: the child this call spawned.
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(self.paths.daemon_endpoint_file());
        }
        result
    }
}

fn wait_healthy(paths: &Paths, child: &mut Child) -> anyhow::Result<()> {
    let deadline = Instant::now() + HEALTHY_WITHIN;
    loop {
        if paths.daemon_endpoint_file().is_file() && answers() {
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            bail!("imperium-core exited with {status}");
        }
        if Instant::now() >= deadline {
            bail!("imperium-core did not answer within 60 s");
        }
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_names_what_is_lost_and_who_must_reconnect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("handoff.json");
        std::fs::write(
            &path,
            r#"{"sessions":[{"session_id":"s","lost_background_commands":2,"lost_terminals":0},
                {"session_id":"t"}],"mcp_clients":["bridge\u001b"]}"#,
        )
        .unwrap();
        let lines = notes(&path);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("Session s: 2 background"));
        assert_eq!(lines[1], "MCP client that has to reconnect: bridge");
    }
}
