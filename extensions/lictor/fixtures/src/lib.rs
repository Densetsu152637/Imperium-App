//! Three small Win32 apps with standard controls, so UI Automation exposes them. Test-only: they
//! keep everything in memory, write no file and open no connection. Each shows its state in a
//! `Status:` line, which is what a task's postcondition reads.

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::run;

/// Which app to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Editor,
    Settings,
    Form,
}

#[cfg(not(windows))]
pub fn run(_kind: Kind) {
    eprintln!("the Lictor fixtures are Windows apps");
    std::process::exit(1);
}
