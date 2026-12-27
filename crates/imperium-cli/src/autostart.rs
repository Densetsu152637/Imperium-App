//! `imperium daemon autostart`: start `imperium-core` when the user logs in, so schedules, project
//! agents, and auto-fix run without the desktop window. The entry itself is written by
//! [`imperium_config::autostart`], which the daemon shares.

use std::path::PathBuf;

use anyhow::{Context, bail};
use imperium_config::autostart;

/// `imperium-core` next to the running `imperium` binary.
fn daemon_path() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe().context("could not find the imperium binary")?;
    let daemon = exe.with_file_name(format!("imperium-core{}", std::env::consts::EXE_SUFFIX));
    if !daemon.is_file() {
        bail!(
            "imperium-core is not next to imperium at {}",
            daemon.display()
        );
    }
    Ok(daemon)
}

pub fn enable() -> anyhow::Result<()> {
    let at = autostart::enable(&daemon_path()?)?;
    println!("imperium-core will start when you log in ({at})");
    Ok(())
}

pub fn disable() -> anyhow::Result<()> {
    if autostart::disable()? {
        println!("imperium-core will no longer start at login");
    } else {
        println!("imperium-core was not set to start at login");
    }
    Ok(())
}

pub fn status() -> anyhow::Result<()> {
    println!(
        "start at login: {}",
        if autostart::is_enabled()? {
            "enabled"
        } else {
            "disabled"
        }
    );
    Ok(())
}
