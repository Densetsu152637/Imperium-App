//! Container names and the sweep of containers a killed daemon left behind.

use crate::gpu::Tool;
use crate::gpu::run_tool_for;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The prefix of every container name, for finding the ones a killed daemon left.
pub const CONTAINER_PREFIX: &str = "imperium-vllm-";

/// A container name: this process's id, a counter and the port, so two daemons or two starts on
/// one port never share one.
pub fn container_name(pid: u32, seq: u64, port: u16) -> String {
    format!("{CONTAINER_PREFIX}{pid}-{seq}-{port}")
}

/// A name no other container of this process has had.
pub fn fresh_container_name(port: u16) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    container_name(
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        port,
    )
}

/// The process id in a container name made by [`container_name`].
pub(super) fn container_owner(name: &str) -> Option<u32> {
    name.strip_prefix(CONTAINER_PREFIX)?
        .split('-')
        .next()?
        .parse()
        .ok()
}

/// The label naming the host and data folder a container belongs to.
pub const SCOPE_LABEL: &str = "imperium.scope";
/// The label naming the daemon (process id) that started a container.
pub const PID_LABEL: &str = "imperium.pid";
/// Longest each Docker call of the sweep may take.
pub const SWEEP_TIMEOUT: Duration = Duration::from_secs(10);

/// What a container belongs to: this host and this data folder (a short hash of its path), so a
/// sweep never touches another user's, another data folder's or another machine's containers.
pub fn scope(data_dir: &Path) -> String {
    use sha2::{Digest, Sha256};
    let host: String = sysinfo::System::host_name()
        .unwrap_or_else(|_| "unknown".into())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(63)
        .collect();
    let digest = Sha256::digest(data_dir.to_string_lossy().as_bytes());
    let hash: String = digest
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{host}:{hash}")
}

/// A scope as [`scope`] makes it: it goes into a command line and a filter.
pub(super) fn valid_scope(scope: &str) -> Result<(), String> {
    let ok = !scope.is_empty()
        && scope.len() <= 100
        && scope
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c));
    ok.then_some(())
        .ok_or_else(|| format!("{scope:?} is not a container scope"))
}

/// Removes the containers a daemon that was killed left behind. Only containers labelled with
/// this host and data folder's `scope` are listed, and of those only the ones whose owner process
/// (`is_alive`) is gone and is not `own_pid`; a pid is only meaningful on the host that made it,
/// which the scope guarantees as long as the daemon and Docker share one pid namespace (a Docker
/// reached through `DOCKER_HOST` may not, so with `remote` set nothing is swept). Each Docker call
/// is killed after `timeout`. Returns the names removed. Failures (no Docker, no permission, a
/// timeout) remove nothing.
pub fn sweep_stale_containers(
    docker: &Path,
    scope: &str,
    own_pid: u32,
    is_alive: &dyn Fn(u32) -> bool,
    remote: bool,
    timeout: Duration,
) -> Vec<String> {
    if remote || valid_scope(scope).is_err() {
        return Vec::new();
    }
    let Some(docker) = docker.to_str() else {
        return Vec::new();
    };
    let label = format!("label={SCOPE_LABEL}={scope}");
    let name = format!("name=^{CONTAINER_PREFIX}");
    let listing = [
        "ps",
        "-a",
        "--filter",
        label.as_str(),
        "--filter",
        name.as_str(),
        "--format",
        "{{.Names}}",
    ];
    let Tool::Ran(listed) = run_tool_for(docker, &listing, timeout) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for name in listed.lines().take(256) {
        let name = name.trim();
        let Some(owner) = container_owner(name) else {
            continue;
        };
        if owner == own_pid || is_alive(owner) {
            continue;
        }
        if matches!(
            run_tool_for(docker, &["rm", "-f", name], timeout),
            Tool::Ran(_)
        ) {
            removed.push(name.to_string());
        }
    }
    removed
}
