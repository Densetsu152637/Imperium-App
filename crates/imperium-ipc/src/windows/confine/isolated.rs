//! One program alone in an AppContainer (`imperium-core confine --profile lookup -- ...`): it
//! inherits the launcher's standard streams and nothing else, has no broker and no workers, and
//! its job holds that one process, so it can start no other. The container has no capability,
//! hence no network, and reads only what was granted to it.

use std::ffi::OsString;
use std::io;
use std::os::windows::io::AsHandle;
use std::path::PathBuf;

use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};

use super::container::{AppContainer, grant_read_execute, grant_read_execute_file};
use super::front::{minimal_environment, standard};
use super::job::{Job, JobLimits};
use super::spawn::{SpawnSpec, spawn_confined};

/// The caps of the memory limit, in MiB.
const MEMORY_RANGE: (u32, u32) = (64, 8192);

/// What the launcher starts alone.
#[derive(Debug)]
pub struct IsolatedLaunch {
    /// The AppContainer profile name.
    pub container: String,
    /// The program, an absolute path.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// The folders it may read, granted to the container before it starts.
    pub read_folders: Vec<PathBuf>,
    /// The committed memory it may use, in MiB.
    pub memory_mib: u32,
}

/// The job of an isolated program: that one process and no other.
fn job_limits(memory_mib: u32) -> JobLimits {
    JobLimits {
        active_processes: Some(1),
        process_memory: None,
        job_memory: Some(
            usize::try_from(u64::from(memory_mib) * 1024 * 1024).unwrap_or(usize::MAX),
        ),
        user_time_ticks: None,
        nested: false,
    }
}

/// Runs the program in its container and job and returns its exit code. Any failure before it
/// starts is an error: it never runs unconfined.
pub fn run_isolated(launch: &IsolatedLaunch) -> io::Result<i32> {
    let (low, high) = MEMORY_RANGE;
    if !(low..=high).contains(&launch.memory_mib) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the memory limit must be {low} to {high}"),
        ));
    }
    // SAFETY: SetErrorMode takes a plain flag set, inherited by the child.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }
    let container = AppContainer::open_or_create(&launch.container)?;
    for folder in &launch.read_folders {
        grant_read_execute(&container, folder)?;
    }
    // A program installed for all users is already readable by every container and its access
    // list cannot be changed here; where it is not readable, the start below fails.
    let _ = grant_read_execute_file(&container, &launch.program);
    let env = minimal_environment(&launch.program, &container)?;
    let cwd = container.temp_folder()?;
    let job = Job::create(job_limits(launch.memory_mib))?;
    let stdin = standard(io::stdin().as_handle().try_clone_to_owned())?;
    let stdout = standard(io::stdout().as_handle().try_clone_to_owned())?;
    let stderr = standard(io::stderr().as_handle().try_clone_to_owned())?;
    let child = spawn_confined(&SpawnSpec {
        container: &container,
        program: &launch.program,
        args: &launch.args,
        env: &env,
        cwd: &cwd,
        jobs: &[&job],
        stdio: [stdin.as_ref(), stdout.as_ref(), stderr.as_ref()],
        inherit: &[],
    })?;
    loop {
        if let Some(code) = child.wait_timeout(std::time::Duration::from_secs(1))? {
            return Ok(i32::from_ne_bytes(code.to_ne_bytes()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_job_holds_one_process() {
        let limits = job_limits(1024);
        assert_eq!(limits.active_processes, Some(1));
        assert_eq!(limits.job_memory, Some(1024 * 1024 * 1024));
    }
}
