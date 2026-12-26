//! A ledger of the server processes (`llama-server`, `vllm`) a daemon started.
//!
//! Servers end with the daemon when it stops gracefully (they are killed on drop, and the
//! daemon stops them at shutdown). A daemon that is killed outright, or crashes, cannot do that,
//! and on Unix a child does not follow its parent down: its servers would run on, holding the
//! GPU, until the next daemon starts. So every server's process id, start time and name is
//! written here when it starts, and the next daemon sweeps what is still running under the
//! same id, start time and name before it loads anything of its own.
//!
//! A server started through a cap unit is matched by id and start time alone: on Linux the unit's
//! launcher `exec`s it, which keeps both and changes the name, usually after it was written down.

use std::path::{Path, PathBuf};

const FILE: &str = "children.txt";
/// Written in place of the name of a server started through a cap unit: any name matches it.
/// No process name holds a `/`.
const ANY_NAME: &str = "/";
/// How far a process's start time may differ from the one written down, in seconds: the
/// process table's start times are rounded and, on Linux, move when the clock is stepped.
const START_SLACK_SECS: u64 = 2;

/// Serialises reads and writes of the ledger: servers may start at the same moment.
static LEDGER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn exclusive() -> std::sync::MutexGuard<'static, ()> {
    LEDGER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How a server was started, which decides what [`sweep`] can know it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    /// Spawned as itself: its name is the one it keeps.
    Directly,
    /// Spawned through a cap unit: its name may still be the launcher's when it is written down.
    InUnit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    pid: u32,
    started: u64,
    name: String,
}

fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            Some(Entry {
                pid: parts.next()?.parse().ok()?,
                started: parts.next()?.parse().ok()?,
                name: parts.next()?.to_string(),
            })
        })
        .collect()
}

fn read(dir: &Path) -> Vec<Entry> {
    std::fs::read_to_string(dir.join(FILE)).map_or_else(|_| Vec::new(), |text| parse(&text))
}

fn write(dir: &Path, entries: &[Entry]) {
    let text: String = entries
        .iter()
        .map(|entry| format!("{} {} {}\n", entry.pid, entry.started, entry.name))
        .collect();
    let path: PathBuf = dir.join(FILE);
    let _ = if text.is_empty() {
        std::fs::remove_file(&path)
    } else {
        std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&path, text))
    };
}

/// What the process table says about `pid`: its start time and name, or `None` when it is gone.
fn identity(system: &mut sysinfo::System, pid: u32) -> Option<(u64, String)> {
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    let process = system.process(pid)?;
    if matches!(
        process.status(),
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    ) {
        return None;
    }
    Some((
        process.start_time(),
        process.name().to_string_lossy().replace(' ', "_"),
    ))
}

fn is_running(system: &mut sysinfo::System, entry: &Entry) -> bool {
    identity(system, entry.pid).is_some_and(|(started, name)| {
        started.abs_diff(entry.started) <= START_SLACK_SECS
            && (entry.name == ANY_NAME || name == entry.name)
    })
}

/// Writes down a server the daemon just started, and forgets the ones that have ended.
pub fn record(dir: &Path, pid: u32, how: Started) {
    let _exclusive = exclusive();
    let Ok(mut system) = sysinfo::System::new() else {
        return;
    };
    let Some((started, name)) = identity(&mut system, pid) else {
        return;
    };
    let mut entries: Vec<Entry> = read(dir)
        .into_iter()
        .filter(|entry| is_running(&mut system, entry))
        .collect();
    let name = match how {
        Started::Directly => name,
        Started::InUnit => ANY_NAME.to_string(),
    };
    entries.push(Entry { pid, started, name });
    write(dir, &entries);
}

/// Ends the servers an earlier daemon left running, and empties the ledger. Returns how many
/// were ended. Only a process with the recorded id and start time is
/// touched, and, unless it was started in a unit, the recorded name.
pub fn sweep(dir: &Path) -> usize {
    let _exclusive = exclusive();
    // Without the process list nothing can be ended, so the ledger is kept for the next daemon.
    let Ok(mut system) = sysinfo::System::new() else {
        return 0;
    };
    let mut ended = 0;
    for entry in read(dir) {
        if !is_running(&mut system, &entry) {
            continue;
        }
        let pid = sysinfo::Pid::from_u32(entry.pid);
        if let Some(process) = system.process(pid) {
            tracing::warn!(pid = entry.pid, name = %process.name().to_string_lossy(), "ending a server an earlier daemon left running");
            process.kill();
            ended += 1;
        }
    }
    write(dir, &[]);
    ended
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    fn child() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "30", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("30");
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a child process")
    }

    #[test]
    fn a_server_left_running_is_ended_by_the_next_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let mut left = child();
        std::thread::sleep(std::time::Duration::from_millis(300));
        record(dir.path(), left.id(), Started::Directly);
        assert_eq!(read(dir.path()).len(), 1);

        assert_eq!(sweep(dir.path()), 1);
        assert!(left.wait().is_ok(), "the server was ended");
        assert!(!dir.path().join(FILE).exists(), "the ledger is empty");
    }

    #[test]
    fn a_start_time_within_the_slack_is_still_the_same_server() {
        let dir = tempfile::tempdir().unwrap();
        let mut left = child();
        std::thread::sleep(std::time::Duration::from_millis(300));
        record(dir.path(), left.id(), Started::Directly);
        let mut entries = read(dir.path());
        // The table's start time moved by a second since it was written down.
        entries[0].started += 1;
        write(dir.path(), &entries);
        assert_eq!(sweep(dir.path()), 1);
        assert!(left.wait().is_ok());
    }

    #[test]
    fn a_unit_server_is_ended_whatever_name_it_was_written_down_under() {
        let dir = tempfile::tempdir().unwrap();
        let mut left = child();
        std::thread::sleep(std::time::Duration::from_millis(300));
        record(dir.path(), left.id(), Started::InUnit);
        assert_eq!(read(dir.path())[0].name, ANY_NAME);
        assert_eq!(sweep(dir.path()), 1);
        assert!(left.wait().is_ok(), "the server was ended");
    }

    #[test]
    fn a_direct_server_under_another_name_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut other = child();
        std::thread::sleep(std::time::Duration::from_millis(300));
        record(dir.path(), other.id(), Started::Directly);
        let mut entries = read(dir.path());
        entries[0].name = "another".into();
        write(dir.path(), &entries);
        assert_eq!(sweep(dir.path()), 0);
        assert!(other.try_wait().unwrap().is_none(), "still running");
        let _ = other.kill();
        let _ = other.wait();
    }

    #[test]
    fn a_reused_process_id_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut other = child();
        std::thread::sleep(std::time::Duration::from_millis(300));
        // The ledger names this id with another start time: the process is not that server.
        for name in ["ping", ANY_NAME] {
            write(
                dir.path(),
                &[Entry {
                    pid: other.id(),
                    started: 1,
                    name: name.into(),
                }],
            );
            assert_eq!(sweep(dir.path()), 0);
        }
        assert!(other.try_wait().unwrap().is_none(), "still running");
        let _ = other.kill();
        let _ = other.wait();
    }
}
