//! Keeping the computer (not the display) awake while the daemon works.

/// What asks the operating system to stay awake. Tests put their own in place.
pub trait Awake: Send + Sync + std::fmt::Debug {
    /// Asks, until the answer is dropped. `Err` says why it cannot be done here.
    fn hold(&self) -> Result<Box<dyn Send>, String>;
}

/// The operating system's own way.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemAwake;

#[cfg(windows)]
impl Awake for SystemAwake {
    fn hold(&self) -> Result<Box<dyn Send>, String> {
        crate::windows::power::Request::new()
            .map(|request| Box::new(request) as Box<dyn Send>)
            .map_err(|error| format!("Windows refused the power request: {error}"))
    }
}

/// A helper process that keeps the machine awake while it runs.
#[cfg(unix)]
struct Helper(std::process::Child);

#[cfg(unix)]
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
impl Awake for SystemAwake {
    fn hold(&self) -> Result<Box<dyn Send>, String> {
        use std::process::{Command, Stdio};
        let daemon = std::process::id().to_string();
        let mut command = if cfg!(target_os = "macos") {
            let mut command = Command::new("caffeinate");
            command.args(["-i", "-w", &daemon]);
            command
        } else {
            let mut command = Command::new("systemd-inhibit");
            // `tail` ends when the daemon does, and the inhibitor with it.
            command.args([
                "--what=sleep:idle",
                "--who=Imperium",
                "--why=An agent is working",
            ]);
            command.args(["tail", &format!("--pid={daemon}"), "-f", "/dev/null"]);
            command
        };
        let name = command.get_program().to_string_lossy().into_owned();
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|child| Box::new(Helper(child)) as Box<dyn Send>)
            .map_err(|error| format!("{name} cannot be started: {error}"))
    }
}
