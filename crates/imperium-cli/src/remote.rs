//! Remote projects over SSH: `imperium remote connect <host>` finds (or starts) `imperium-core` on
//! the host, forwards its loopback port through SSH, and records the forwarded endpoint so
//! `imperium --remote <name> ...` talks to the remote daemon, which owns the host's files,
//! processes, models, and GPUs. Keys stay in the user's SSH agent; nothing is stored but the
//! remote daemon's per-launch token, in a file only the user can read.
//!
//! Remotes over TLS (`imperium remote add`) are in [`tls`].

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use imperium_config::Paths;
use imperium_config::ssh_server::{SshServerFolder, socket_forward_args};
use imperium_protocol::discovery::DaemonEndpoint;

/// The longest remote name.
const MAX_REMOTE_NAME: usize = 64;

/// Device names Windows reserves in every folder, whatever the extension.
const WINDOWS_DEVICES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Refuses a remote name that is not a plain file name: it becomes `remotes/<name>.json` (and
/// `.sock`), so it is ASCII letters, digits, `.`, `-` and `_`, starts with a letter or digit,
/// does not end with `.`, holds no `..`, and is no Windows device name. Nothing else is
/// accepted, whatever the platform, so a name never leaves the remotes folder.
pub fn check_name(name: &str) -> anyhow::Result<()> {
    let plain = !name.is_empty()
        && name.len() <= MAX_REMOTE_NAME
        && name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && !name.ends_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    let stem = name.split('.').next().unwrap_or_default();
    let device = WINDOWS_DEVICES
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device));
    if !plain || device {
        bail!(
            "{name:?} cannot name a remote: use up to {MAX_REMOTE_NAME} ASCII letters, digits, \
             `.`, `-` and `_`, starting with a letter or digit"
        );
    }
    Ok(())
}

/// The name `connect` records a destination under when no `--name` is given: every character
/// that cannot be in a remote name becomes `_`. Still checked with [`check_name`].
fn default_name(destination: &str) -> String {
    destination
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Where forwarded remote endpoints are recorded; refused for a name [`check_name`] refuses.
pub fn endpoint_file(paths: &Paths, name: &str) -> anyhow::Result<PathBuf> {
    check_name(name)?;
    Ok(paths
        .data_dir()
        .join("remotes")
        .join(format!("{name}.json")))
}

/// The remote daemon's port, from its `ws://127.0.0.1:<port>/rpc` URL.
fn port_of(url: &str) -> Option<u16> {
    url.strip_prefix("ws://127.0.0.1:")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

/// `connect` writes (and later deletes) `remotes/<name>.json`: it must not take the name of a TLS
/// remote, whose record and token are the user's to remove.
fn refuse_tls_name(paths: &Paths, name: &str) -> anyhow::Result<()> {
    if tls_record(paths, name)?.is_some() {
        bail!(
            "{name} is a TLS remote; choose another --name, or `imperium remote remove {name}` first"
        );
    }
    Ok(())
}

/// `ssh` arguments that forward `local` on this machine to `remote` on the host's loopback.
pub fn forward_args(destination: &str, local: u16, remote: u16) -> Vec<String> {
    vec![
        "-N".into(),
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-L".into(),
        format!("127.0.0.1:{local}:127.0.0.1:{remote}"),
        // A destination that starts with `-` is a host name, never an option.
        "--".into(),
        destination.into(),
    ]
}

fn ssh_output(destination: &str, remote_command: &str) -> anyhow::Result<std::process::Output> {
    Command::new("ssh")
        .args(["-o", "BatchMode=yes", "--", destination, remote_command])
        .stdin(Stdio::null())
        .output()
        .context("could not run ssh")
}

/// The host's daemon endpoint, starting the daemon there if it is not running.
fn remote_endpoint(destination: &str) -> anyhow::Result<DaemonEndpoint> {
    let mut output = ssh_output(destination, "imperium daemon endpoint")?;
    if !output.status.success() {
        let started = ssh_output(destination, "imperium daemon start")?;
        if !started.status.success() {
            bail!(
                "imperium is not installed on {destination}, or its daemon would not start: {}",
                String::from_utf8_lossy(&started.stderr).trim()
            );
        }
        output = ssh_output(destination, "imperium daemon endpoint")?;
    }
    if !output.status.success() {
        bail!(
            "could not read the daemon endpoint on {destination}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).context("the remote endpoint was not valid JSON")
}

/// Read the host-mounted endpoint without starting any process on the remote server.
fn server_endpoint(destination: &str, folder: &SshServerFolder) -> anyhow::Result<DaemonEndpoint> {
    let output = Command::new("ssh")
        .args(folder.endpoint_args(destination))
        .stdin(Stdio::null())
        .output()
        .context("could not run ssh")?;
    if !output.status.success() {
        bail!(
            "could not read the mounted endpoint.json on {destination}. Start the server stack there, and check the host folder and SSH configuration."
        );
    }
    let endpoint: DaemonEndpoint = serde_json::from_slice(&output.stdout)
        .context("the server's endpoint.json was not valid JSON")?;
    if endpoint.socket.is_none() {
        bail!("{destination}'s endpoint.json names no socket");
    }
    Ok(endpoint)
}

fn free_port() -> anyhow::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

fn write_private(path: &std::path::Path, text: &str) -> anyhow::Result<()> {
    write_private_with(path, text, false)
}

/// Like [`write_private`], but with `exclusive` it fails when the file already exists (the
/// check and the create are one step, so nothing is replaced in between).
fn write_private_with(path: &std::path::Path, text: &str, exclusive: bool) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options.open(path)?.write_all(text.as_bytes())?;
    Ok(())
}

/// Connects to `destination` and keeps the SSH forward open until it ends or Ctrl+C.
pub fn connect(
    destination: &str,
    name: Option<String>,
    local_port: Option<u16>,
    over_socket: bool,
    server_dir: Option<String>,
) -> anyhow::Result<()> {
    let name = name.unwrap_or_else(|| default_name(destination));
    check_name(&name)?;
    // A server in a container: its folder is on the host, `imperium` need not be (it never is
    // started there), and the socket is the folder's `daemon.sock`.
    let server_dir = server_dir
        .as_deref()
        .map(SshServerFolder::parse)
        .transpose()
        .map_err(anyhow::Error::msg)?;
    if over_socket && !cfg!(unix) {
        bail!("--socket needs a Unix machine on this side; connect without it");
    }
    if server_dir.is_some() && !over_socket {
        bail!("--server-dir forwards the server's socket; add --socket");
    }
    let paths = Paths::from_env()?;
    refuse_tls_name(&paths, &name)?;
    let remote = match &server_dir {
        Some(dir) => server_endpoint(destination, dir)?,
        None => remote_endpoint(destination)?,
    };
    let file = endpoint_file(&paths, &name)?;
    let (forwarded, args) = if over_socket {
        let local = file.with_extension("sock");
        let args = match (&server_dir, remote.socket.as_deref()) {
            (Some(folder), _) => folder.forward_args(destination, &local),
            (None, Some(socket)) if socket.starts_with('/') => {
                socket_forward_args(destination, &local, socket)
            }
            (None, Some(_)) => bail!(
                "{destination} listens on a Windows named pipe, which SSH cannot forward; connect without --socket"
            ),
            (None, None) => bail!(
                "{destination} has no local socket; set daemon.socket = true there and restart its daemon, or check its log for why the socket could not open"
            ),
        };
        // No URL: the client reaches the daemon through the forwarded socket alone.
        let forwarded = DaemonEndpoint {
            url: String::new(),
            socket: Some(local.display().to_string()),
            ..remote
        };
        (forwarded, args)
    } else {
        let remote_port = port_of(&remote.url)
            .with_context(|| format!("unexpected remote daemon URL {}", remote.url))?;
        let local = match local_port {
            Some(port) => port,
            None => free_port()?,
        };
        let forwarded = DaemonEndpoint {
            url: format!("ws://127.0.0.1:{local}/rpc"),
            // The remote's socket path means nothing on this machine.
            socket: None,
            ..remote
        };
        (forwarded, forward_args(destination, local, remote_port))
    };
    write_private(&file, &serde_json::to_string_pretty(&forwarded)?)?;
    let mut tunnel = Command::new("ssh")
        .args(args)
        .spawn()
        .context("could not start the SSH forward")?;
    println!(
        "connected to imperium-core on {destination} (protocol {}); use `imperium --remote {name} ...`. \
         Press Ctrl+C to disconnect.",
        forwarded.protocol
    );
    let status = tunnel.wait();
    let _ = std::fs::remove_file(&file);
    if over_socket {
        let _ = std::fs::remove_file(file.with_extension("sock"));
    }
    let status = status.context("the SSH forward failed")?;
    if !status.success() {
        bail!("the SSH forward to {destination} ended: {status}");
    }
    Ok(())
}

/// `imperium daemon endpoint`: prints this machine's daemon endpoint as JSON (used over SSH).
pub fn print_endpoint() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let endpoint = imperium_protocol::discovery::read_endpoint(&paths.daemon_endpoint_file())
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    println!("{}", serde_json::to_string(&endpoint)?);
    Ok(())
}

/// `imperium daemon start`: starts `imperium-core` in the background and waits for it to listen.
pub fn start_daemon() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let endpoint_file = paths.daemon_endpoint_file();
    if endpoint_file.is_file() {
        println!("imperium-core is already running");
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let daemon = exe.with_file_name(format!("imperium-core{}", std::env::consts::EXE_SUFFIX));
    Command::new(&daemon)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("could not start {}", daemon.display()))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if endpoint_file.is_file() {
            println!("imperium-core started");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    bail!("imperium-core did not start within 15 s")
}

mod tls;

pub use tls::{add, connect_tls, list, remove, tls_record};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_name_is_a_plain_file_name() {
        for good in ["gpu-box", "user_host.example.com", "box2", "A.b-c_d"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/../b",
            "a/b",
            "a\\b",
            "C:x",
            "/abs",
            ".hidden",
            "-opt",
            "trailing.",
            "a..b",
            "spa ce",
            "nul",
            "CON.box",
            "lpt1",
            "caf\u{e9}",
            "x\0y",
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name(&"a".repeat(MAX_REMOTE_NAME + 1)).is_err());
        let paths = Paths::under(std::path::Path::new("/home/me/.imperium"));
        assert!(endpoint_file(&paths, "../../escape").is_err());
        assert!(
            endpoint_file(&paths, "box")
                .unwrap()
                .ends_with("remotes/box.json")
        );
    }

    #[test]
    fn a_destination_gives_a_name_that_passes_the_check() {
        assert_eq!(default_name("me@gpu-box:22"), "me_gpu-box_22");
        assert_eq!(default_name("[::1]"), "___1_");
        assert!(check_name(&default_name("me@gpu.example.com")).is_ok());
        // What cannot be made plain is still refused, never written.
        assert!(check_name(&default_name("..")).is_err());
    }

    #[test]
    fn forwards_target_the_remote_loopback() {
        assert_eq!(port_of("ws://127.0.0.1:52011/rpc"), Some(52011));
        assert_eq!(port_of("ws://example.com:1/rpc"), None);
        let args = forward_args("gpu-box", 40000, 52011).join(" ");
        assert_eq!(
            args,
            "-N -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -L 127.0.0.1:40000:127.0.0.1:52011 -- gpu-box"
        );
    }

    #[test]
    fn a_relative_server_folder_or_one_that_could_break_the_quoting_is_refused() {
        for bad in [
            "run",
            "./run",
            "",
            "~/run",
            "/srv/it's",
            "/srv/\"run\"",
            "/srv/a:b",
            "/srv/run\nrm -rf x",
            "/srv/run\rx",
            "/srv/run\0x",
            "/srv/run\t",
        ] {
            assert!(SshServerFolder::parse(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn socket_forwards_stay_private_and_replace_a_dead_one() {
        let args = socket_forward_args(
            "gpu-box",
            std::path::Path::new("/home/me/remotes/gpu-box.sock"),
            "/home/me/.local/share/imperium/ipc/daemon.sock",
        )
        .join(" ");
        assert_eq!(
            args,
            "-N -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 \
             -o StreamLocalBindMask=0177 -o StreamLocalBindUnlink=yes \
             -L /home/me/remotes/gpu-box.sock:/home/me/.local/share/imperium/ipc/daemon.sock -- gpu-box"
        );
    }
}
