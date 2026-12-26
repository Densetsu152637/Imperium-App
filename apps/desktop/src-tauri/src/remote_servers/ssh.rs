//! Run OpenSSH without prompting and hold its private socket and child for the client lifetime.

use std::process::Stdio;
use std::time::Duration;

use imperium_config::ssh_server::{SshServerFolder, SshSocketFolder};
use imperium_protocol::discovery::DaemonEndpoint;
use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};

const ENDPOINT_LIMIT: u64 = 64 * 1024;
const SSH_ERROR: &str = "Could not read the server endpoint over SSH. Check the known host, your SSH agent and the mounted socket folder.";
const FORWARD_ERROR: &str = "Could not forward the server socket over SSH.";

pub(super) struct Tunnel {
    // Drop in this order: request child termination before unlinking the private socket.
    child: Child,
    _folder: SshSocketFolder,
}

impl Tunnel {
    pub(super) async fn open(
        destination: &str,
        folder: &str,
    ) -> Result<(Self, DaemonEndpoint), &'static str> {
        let folder = SshServerFolder::parse(folder)?;
        let mut endpoint = read_endpoint(&folder, destination).await?;
        let socket_home = SshSocketFolder::create().map_err(|_| FORWARD_ERROR)?;
        let socket = socket_home.socket();
        let child = command(&folder.forward_args(destination, &socket))
            .stdout(Stdio::null())
            .spawn()
            .map_err(|_| FORWARD_ERROR)?;
        let mut tunnel = Self {
            child,
            _folder: socket_home,
        };
        // OpenSSH owns this private directory's only socket entry. The outer attach timeout
        // also bounds authentication and handshake after it appears.
        loop {
            if tunnel
                .child
                .try_wait()
                .map_err(|_| FORWARD_ERROR)?
                .is_some()
            {
                return Err(FORWARD_ERROR);
            }
            if socket.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        endpoint.url.clear();
        endpoint.socket = Some(socket.to_str().ok_or(FORWARD_ERROR)?.to_owned());
        Ok((tunnel, endpoint))
    }

    pub(super) async fn stop(mut self) {
        let _ = self.child.kill().await;
    }
}

async fn read_endpoint(
    folder: &SshServerFolder,
    destination: &str,
) -> Result<DaemonEndpoint, &'static str> {
    let mut child = command(&folder.endpoint_args(destination))
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| SSH_ERROR)?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or(SSH_ERROR)?
        .take(ENDPOINT_LIMIT + 1);
    let mut bytes = Vec::new();
    stdout
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| SSH_ERROR)?;
    drop(stdout);
    if bytes.len() as u64 > ENDPOINT_LIMIT || !child.wait().await.map_err(|_| SSH_ERROR)?.success()
    {
        return Err(SSH_ERROR);
    }
    let endpoint: DaemonEndpoint = serde_json::from_slice(&bytes).map_err(|_| SSH_ERROR)?;
    if endpoint.socket.as_deref().is_none_or(str::is_empty)
        || !super::records::usable_token(&endpoint.token)
    {
        return Err(SSH_ERROR);
    }
    Ok(endpoint)
}

fn command(args: &[String]) -> Command {
    let mut command = Command::new("ssh");
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}
