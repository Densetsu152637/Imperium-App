//! Processes told apart from later ones with the same id, and the launch a killed daemon left.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use imperium_local::searxng_env;
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use super::command::LAUNCH_OPTION;

/// A process, told from a later one with the same id by when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Member {
    pub(super) pid: u32,
    /// See [`start_mark`].
    pub(super) started: String,
}

impl Member {
    /// The process that has the id `pid` now.
    pub(super) fn now(pid: u32) -> Option<Self> {
        Some(Member {
            pid,
            started: start_mark(pid)?,
        })
    }
}

/// When the process `pid` started, in a form to compare for equality only; `None` when no such
/// process runs. On Linux the kernel's own count of ticks since boot, with the boot's id: a clock
/// that is set does not change it.
#[cfg(target_os = "linux")]
pub(super) fn start_mark(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let ticks = stat_start(&stat)?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("{}:{ticks}", boot.trim()))
}

/// The start time (field 22) in the text of `/proc/<pid>/stat`; `None` for a zombie. The name
/// (field 2) is in parentheses and may hold anything, so fields are counted after the last one.
#[cfg(any(target_os = "linux", test))]
pub(super) fn stat_start(stat: &str) -> Option<u64> {
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    // Field 3, the state, was the first after the name.
    fields.nth(22 - 4)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
pub(super) fn start_mark(pid: u32) -> Option<String> {
    let mut system = System::new().ok()?;
    let process = look_up(&mut system, pid, ProcessRefreshKind::nothing())?;
    if matches!(
        process.status(),
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    ) {
        return None;
    }
    Some(process.start_time().to_string())
}

fn look_up(system: &mut System, pid: u32, what: ProcessRefreshKind) -> Option<&sysinfo::Process> {
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, what.without_tasks());
    system.process(pid)
}

/// The process `root` (first) and its descendants; empty when `root` is gone, also when another
/// process has its id now. A process counts as a child only when it did not start before its
/// parent, so a parent id that was reused links nothing.
pub(super) fn tree(root: &Member) -> Vec<Member> {
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    let Some(first) = system.process(Pid::from_u32(root.pid)) else {
        return Vec::new();
    };
    let mut started = HashMap::from([(root.pid, first.start_time())]);
    let mut order = vec![root.pid];
    loop {
        let more: Vec<(u32, u64)> = system
            .processes()
            .iter()
            .filter(|(pid, process)| {
                !started.contains_key(&pid.as_u32()) && process.thread_kind().is_none()
            })
            .filter_map(|(pid, process)| {
                let parent = started.get(&process.parent()?.as_u32())?;
                (process.start_time() >= *parent).then(|| (pid.as_u32(), process.start_time()))
            })
            .collect();
        if more.is_empty() {
            break;
        }
        order.extend(more.iter().map(|(pid, _)| *pid));
        started.extend(more);
    }
    let members: Vec<Member> = order.into_iter().filter_map(Member::now).collect();
    if members.first() == Some(root) {
        members
    } else {
        Vec::new()
    }
}

/// Ends those of `members` that still run, in order.
pub(super) fn end_members(members: &[Member]) {
    let Ok(mut system) = System::new() else {
        return;
    };
    for member in members {
        if start_mark(member.pid).as_ref() == Some(&member.started)
            && let Some(process) = look_up(&mut system, member.pid, ProcessRefreshKind::nothing())
        {
            process.kill();
        }
    }
}

// ---- what a killed daemon left ----------------------------------------------------------------

/// The launch written down for the next daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Instance {
    pub(super) pid: u32,
    /// The process's [`start_mark`].
    pub(super) started: String,
    pub(super) launch_id: String,
    pub(super) commit: String,
    pub(super) port: u16,
}

pub(super) fn instance_path(data_dir: &Path) -> PathBuf {
    searxng_env::run_dir(data_dir).join("instance.json")
}

impl Instance {
    pub(super) fn write(&self, data_dir: &Path) {
        let written = serde_json::to_vec_pretty(self)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(instance_path(data_dir), bytes));
        if let Err(error) = written {
            tracing::warn!(%error, "local search: the launch could not be written down; a killed daemon would leave the server running");
        }
    }

    /// Whether the process with the recorded id is this launch: the same start, and a command
    /// line with the launch id and the absolute path of the install's launcher.
    fn still_runs(&self, data_dir: &Path) -> bool {
        if !searxng_env::valid_commit(&self.commit)
            || self.launch_id.is_empty()
            || start_mark(self.pid).as_ref() != Some(&self.started)
        {
            return false;
        }
        let Ok(mut system) = System::new() else {
            return false;
        };
        let Some(process) = look_up(
            &mut system,
            self.pid,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        ) else {
            return false;
        };
        let line = process.cmd();
        let launcher = searxng_env::launcher_path(data_dir, &self.commit).into_os_string();
        line.contains(&launcher)
            && line
                .windows(2)
                .any(|pair| pair[0] == LAUNCH_OPTION && pair[1] == self.launch_id.as_str())
    }
}

/// Stops the server the last daemon left running, with everything it started, and forgets it.
/// Whether there was one.
pub(super) fn sweep(data_dir: &Path) -> bool {
    let path = instance_path(data_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    let left = serde_json::from_slice::<Instance>(&bytes)
        .ok()
        .filter(|instance| instance.still_runs(data_dir));
    if let Some(instance) = &left {
        tracing::warn!(
            pid = instance.pid,
            "stopping the search server an earlier daemon left running"
        );
        end_members(&tree(&Member {
            pid: instance.pid,
            started: instance.started.clone(),
        }));
    }
    let _ = std::fs::remove_file(&path);
    left.is_some()
}
