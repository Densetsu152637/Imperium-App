//! With no worker mode and no pairing the pool opens no listener and no connection. The probe
//! reads this whole process's TCP sockets from the kernel, so this file holds one test: another
//! one's sockets would be counted too.
#![cfg(target_os = "linux")]

mod common;

use std::collections::HashSet;
use std::sync::Arc;

use imperium_config::{MemorySecrets, Paths};
use imperium_core::{DaemonState, pool};

/// The local and remote address and the state of every TCP socket this process holds, as the
/// kernel writes them.
fn tcp_sockets() -> Vec<String> {
    let held: HashSet<String> = std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter_map(|link| {
            let link = link.to_string_lossy().into_owned();
            let inode = link.strip_prefix("socket:[")?.strip_suffix(']')?;
            Some(inode.to_string())
        })
        .collect();
    ["/proc/self/net/tcp", "/proc/self/net/tcp6"]
        .into_iter()
        .filter_map(|table| std::fs::read_to_string(table).ok())
        .flat_map(|table| {
            table
                .lines()
                .skip(1)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter_map(|row| {
            let columns: Vec<&str> = row.split_whitespace().collect();
            held.contains(*columns.get(9)?)
                .then(|| columns[1..4].join(" "))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pool_that_is_off_binds_nothing_and_connects_nowhere() {
    let home = tempfile::tempdir().unwrap();
    let daemon = DaemonState::with_secrets(
        Paths::under(home.path()),
        common::config::default_settings(),
        None,
        Arc::new(MemorySecrets::new()),
    );
    let before = tcp_sockets();
    // What a daemon does as it starts, and the calls that only look.
    assert_eq!(pool::resume(&daemon).await.unwrap(), None);
    assert!(!pool::status(&daemon).unwrap().enabled);
    assert!(pool::of(&daemon).unwrap().peers().is_empty());
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(tcp_sockets(), before);
    }
    assert!(!Paths::under(home.path()).data_dir().join("pool").exists());

    // The probe does see a listener once the user turns worker mode on.
    let loopback = Some("127.0.0.1:0".parse().unwrap());
    let on = pool::enable(&daemon, true, loopback, None).await.unwrap();
    assert!(on.enabled);
    assert_eq!(tcp_sockets().len(), before.len() + 1);
}
