//! Same-user local sockets for the daemon: a Unix domain socket on Unix, a named pipe on
//! Windows. Both carry the same byte stream as the loopback TCP listener, so the daemon runs the
//! one HTTP and WebSocket server over either and the one token check applies to all of them.
//!
//! Only the current user can connect: the socket file is created inside a private (0700)
//! directory and set to 0600; the pipe gets a DACL granting access to the current user's SID and
//! nobody else, and refuses remote clients. A local connection is not trusted for being local;
//! the daemon still asks for its token.

#![warn(unreachable_pub)]

#[cfg(target_os = "macos")]
mod copy_metadata;
mod inherited_fds;
mod keep_awake;
#[cfg(target_os = "linux")]
mod landlock_exec;
mod loader_env;
#[cfg(target_os = "macos")]
mod macos_presence;
#[cfg(target_os = "macos")]
mod macos_sandbox;
mod presence;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
pub use copy_metadata::{copy_access_list, copy_flags};
pub use inherited_fds::close_inherited_on_exec;
pub use keep_awake::{Awake, SystemAwake};
#[cfg(target_os = "linux")]
pub use landlock_exec::{LANDLOCK_NOT_ENFORCED, confine_before_exec};
pub use loader_env::refused_variable;
#[cfg(target_os = "macos")]
pub use macos_presence::device_owner_check;
#[cfg(target_os = "macos")]
pub use macos_sandbox::is_sandboxed;
pub use presence::Presence;
#[cfg(unix)]
pub use unix::{Listener, Stream, connect, is_busy, peer_pid};
#[cfg(windows)]
pub use windows::confine;
#[cfg(windows)]
pub use windows::replace;
#[cfg(all(windows, feature = "test-support"))]
pub use windows::set_folder_access;
#[cfg(windows)]
pub use windows::{
    ClientProcess, Elevated, Guard, Listener, Stream, TcpSocket, client_process, connect,
    current_user_sid, file_acl, harden_dll_search, hello_check, is_busy, link_count,
    other_user_writer, other_writer, peer_pid, restrict_folder_to_administrators,
    restrict_folder_to_current_user, restrict_to_current_user, reveal, run_elevated, tcp_sockets,
};

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    /// The daemon's side of a real connection reports the process on the other end: here this
    /// one, which made both ends. The pipe's expected server is this process too.
    #[tokio::test]
    async fn the_accepted_end_knows_its_peers_process_id() {
        let dir = tempfile::tempdir().unwrap();
        let mut listener = Listener::bind(dir.path()).unwrap();
        let address = listener.address();
        let accepting = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            (listener, stream)
        });
        let client = connect(&address, Some(std::process::id())).await.unwrap();
        let (_listener, server) = accepting.await.unwrap();
        assert_eq!(peer_pid(&server), Some(std::process::id()));
        // The client's own end does not know its peer through this call on a pipe; on a Unix
        // socket it does, and it is this process too.
        #[cfg(unix)]
        assert_eq!(peer_pid(&client), Some(std::process::id()));
        #[cfg(windows)]
        assert_eq!(peer_pid(&client), None);
    }
}
