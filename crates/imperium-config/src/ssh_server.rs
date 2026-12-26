//! OpenSSH argument contract for attaching to a container server's host-mounted Unix socket.

use std::path::Path;

use crate::{SOCKET_DIR_ENDPOINT, SOCKET_FILE};

/// A validated host folder, shared by the CLI and desktop.
pub struct SshServerFolder(String);

impl SshServerFolder {
    /// Accepts an absolute Unix folder, including spaces, that is safe in the remote command
    /// and in OpenSSH's colon-delimited stream-local forward.
    pub fn parse(folder: &str) -> Result<Self, &'static str> {
        if !folder.starts_with('/') || folder.len() > 4096 {
            return Err(
                "the server socket folder must be an absolute Unix path of at most 4096 bytes",
            );
        }
        if folder
            .chars()
            .any(|character| matches!(character, '\'' | '"' | ':') || character.is_control())
        {
            return Err(
                "the server socket folder cannot contain quotes, colons or control characters",
            );
        }
        Ok(Self(folder.trim_end_matches('/').into()))
    }

    /// The argv for reading the mounted endpoint over SSH. No daemon is started.
    pub fn endpoint_args(&self, destination: &str) -> Vec<String> {
        let mut args = server_options();
        args.extend([
            "--".into(),
            destination.into(),
            endpoint_read_command(&self.0),
        ]);
        args
    }

    /// The argv for forwarding the host-mounted socket. The endpoint's in-container path
    /// is unusable on the host.
    pub fn forward_args(&self, destination: &str, local: &Path) -> Vec<String> {
        let mut args = server_options();
        args.extend(socket_forward_args(
            destination,
            local,
            &format!("{}/{SOCKET_FILE}", self.0),
        ));
        args
    }
}

/// The remote shell sees the folder as one operand.
fn endpoint_read_command(folder: &str) -> String {
    format!("cat -- '{folder}/{SOCKET_DIR_ENDPOINT}'")
}

// The desktop needs independently owned, noninteractive processes. Use the same strict identity
// policy for the endpoint read and the forward, even when the user's defaults allow weaker
// settings or connection multiplexing.
fn server_options() -> Vec<String> {
    [
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=8",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ForkAfterAuthentication=no",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

/// OpenSSH argv for a Unix socket forward.
pub fn socket_forward_args(destination: &str, local: &Path, remote: &str) -> Vec<String> {
    vec![
        "-N".into(),
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-o".into(),
        "StreamLocalBindMask=0177".into(),
        "-o".into(),
        "StreamLocalBindUnlink=yes".into(),
        "-L".into(),
        format!("{}:{remote}", local.display()),
        "--".into(),
        destination.into(),
    ]
}

/// A private temporary directory which contains the local end of an SSH forward.
#[cfg(unix)]
pub struct SshSocketFolder(std::path::PathBuf);

#[cfg(unix)]
impl SshSocketFolder {
    /// Creates a private directory with a short path to fit Unix socket address limits.
    pub fn create() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt as _;

        let id = getrandom::u64()
            .map_err(|_| std::io::Error::other("random socket folder unavailable"))?;
        let path = Path::new("/tmp").join(format!("imperium-ssh-{id:016x}"));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    /// Where OpenSSH creates the forwarded socket.
    pub fn socket(&self) -> std::path::PathBuf {
        self.0.join("daemon.sock")
    }
}

#[cfg(unix)]
impl Drop for SshSocketFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.socket());
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_folder_with_spaces_uses_the_host_mount_and_one_quoted_operand() {
        let folder = SshServerFolder::parse("/srv/imperium data/").unwrap();
        let endpoint = folder.endpoint_args("dev@server");
        assert_eq!(
            &endpoint[endpoint.len() - 3..],
            [
                "--",
                "dev@server",
                "cat -- '/srv/imperium data/endpoint.json'"
            ]
        );
        let forward = folder.forward_args("dev@server", Path::new("/tmp/local.sock"));
        assert_eq!(
            &forward[forward.len() - 4..],
            [
                "-L",
                "/tmp/local.sock:/srv/imperium data/daemon.sock",
                "--",
                "dev@server"
            ]
        );
        for args in [&endpoint, &forward] {
            assert!(args.iter().any(|arg| arg == "StrictHostKeyChecking=yes"));
            assert!(args.iter().any(|arg| arg == "BatchMode=yes"));
        }
    }

    #[test]
    fn only_absolute_folders_safe_for_the_ssh_argument_are_accepted() {
        for folder in ["relative", "/path:port", "/path'folder", "/line\nbreak"] {
            assert!(SshServerFolder::parse(folder).is_err());
        }
    }
}
