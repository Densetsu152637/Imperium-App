//! The local daemon around a swap: snapshot, stop, start and health check.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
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
            client.call::<SystemHandoff>(SystemHandoffParams {}).await?;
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
        let mut child = Command::new(&program)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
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
