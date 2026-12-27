//! Start `imperium-core` when the user logs in. Per-user only: a `Run` registry value on
//! Windows, a LaunchAgent on macOS, an XDG autostart entry on Linux. The CLI
//! (`imperium daemon autostart`) and the daemon (`daemon.autostart_set`) share it.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

fn fail(message: String) -> io::Error {
    io::Error::other(message)
}

fn context(error: &io::Error, what: &str, path: &Path) -> io::Error {
    fail(format!("{what} {}: {error}", path.display()))
}

const NAME: &str = "Imperium";
const LABEL: &str = "ai.imperium.daemon";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// The XDG autostart file name the daemon had before it was renamed `imperium-core`. Enabling
/// replaces it, disabling removes it, and status still counts it. (The Windows registry value
/// and the macOS LaunchAgent label did not change, so enabling simply rewrites them.)
const LEGACY_DESKTOP_ENTRY: &str = "imperiumd.desktop";

/// The daemon's path as text for an autostart entry. Refused when it is not UTF-8 (it would be
/// written as something else) or holds a control character (a line break would end the entry's
/// line and start another), so what is written always names exactly this file.
fn entry_text(daemon: &Path) -> io::Result<&str> {
    let text = daemon
        .to_str()
        .ok_or_else(|| fail(format!("{} is not valid UTF-8", daemon.display())))?;
    if text.chars().any(char::is_control) {
        return Err(fail(format!(
            "{} holds a control character, so it is not written into a login entry",
            text.escape_debug()
        )));
    }
    Ok(text)
}

/// The command Windows runs at login: starts the daemon without a console window. The path is
/// a PowerShell single-quoted string inside a double-quoted argument: every quote PowerShell
/// reads as a single quote is doubled, and a `"` (which no Windows path holds) is refused.
pub fn windows_command(daemon: &Path) -> io::Result<String> {
    let text = entry_text(daemon)?;
    if text.contains('"') {
        return Err(fail(format!(
            "{text} holds a double quote, so it is not written into a login entry"
        )));
    }
    let mut quoted = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            quoted.push(c);
        }
        // `-FilePath` reads `[` and `]` as wildcards, so a backtick keeps them literal.
        if matches!(c, '`' | '[' | ']') {
            quoted.push('`');
        }
        quoted.push(c);
    }
    Ok(format!(
        "powershell.exe -NoProfile -WindowStyle Hidden -Command \"Start-Process -WindowStyle Hidden -FilePath '{quoted}'\""
    ))
}

/// `text` as XML character data or an attribute value.
fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            c => escaped.push(c),
        }
    }
    escaped
}

/// A LaunchAgent that starts the daemon at login; the path is XML-escaped.
pub fn launch_agent(daemon: &Path) -> io::Result<String> {
    let path = xml_escape(entry_text(daemon)?);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{path}</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    ))
}

/// `text` as one quoted argument of a desktop entry's `Exec` key (the Desktop Entry
/// Specification): `"`, `` ` ``, `$` and `\` take a backslash inside the quotes, `%` (a field
/// code) is doubled, and then the string-value escape doubles every backslash.
fn exec_argument(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// An XDG autostart entry that starts the daemon at login; the path is one quoted, escaped
/// `Exec` argument.
pub fn desktop_entry(daemon: &Path) -> io::Result<String> {
    let exec = exec_argument(entry_text(daemon)?);
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName={NAME} daemon\nExec={exec}\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
    ))
}

fn home() -> io::Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| fail("HOME is not set".into()))
}

fn xdg_autostart_dir() -> io::Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .map_or_else(|| home().map(|home| home.join(".config")), Ok)?;
    Ok(config.join("autostart"))
}

fn entry_file() -> io::Result<PathBuf> {
    Ok(if cfg!(target_os = "macos") {
        home()?
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"))
    } else {
        xdg_autostart_dir()?.join("imperium-core.desktop")
    })
}

/// The pre-rename autostart entry, on systems that use XDG autostart files.
fn legacy_entry_file() -> io::Result<Option<PathBuf>> {
    if cfg!(windows) || cfg!(target_os = "macos") {
        return Ok(None);
    }
    Ok(Some(xdg_autostart_dir()?.join(LEGACY_DESKTOP_ENTRY)))
}

/// Removes the pre-rename autostart entry; whether there was one.
fn remove_legacy_entry() -> io::Result<bool> {
    let Some(file) = legacy_entry_file()? else {
        return Ok(false);
    };
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(context(&error, "could not remove", &file)),
    }
}

fn reg(args: &[&str]) -> io::Result<std::process::Output> {
    let mut command = Command::new("reg");
    command.args(args);
    // The daemon has no console; without this one would flash up.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .output()
        .map_err(|error| fail(format!("could not run reg.exe: {error}")))
}

/// Whether the running daemon `exe` can write a login entry for itself, and why not.
/// `appdir` is the `APPDIR` of an AppImage, whose mount path changes on every run.
pub fn support(exe: &Path, appdir: Option<&Path>, server: bool) -> Result<(), &'static str> {
    if server {
        return Err("a server daemon is started by the server, not by a login");
    }
    let mounted = exe
        .components()
        .any(|part| part.as_os_str().to_string_lossy().starts_with(".mount_"));
    if mounted || appdir.is_some_and(|dir| !dir.as_os_str().is_empty() && exe.starts_with(dir)) {
        return Err("the daemon runs from an AppImage, whose path changes on every run");
    }
    if exe.file_stem().and_then(|stem| stem.to_str()) != Some("imperium-core") {
        return Err("this daemon is not an imperium-core binary a login entry could start");
    }
    Ok(())
}

/// Writes the entry that starts `daemon` at login; returns where it was written.
pub fn enable(daemon: &Path) -> io::Result<String> {
    if cfg!(windows) {
        let command = windows_command(daemon)?;
        let output = reg(&[
            "add", RUN_KEY, "/v", NAME, "/t", "REG_SZ", "/d", &command, "/f",
        ])?;
        if !output.status.success() {
            return Err(fail(format!(
                "reg add failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        return Ok(format!("registry {RUN_KEY}\\{NAME}"));
    }
    let file = entry_file()?;
    let contents = if cfg!(target_os = "macos") {
        launch_agent(daemon)?
    } else {
        desktop_entry(daemon)?
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| context(&error, "could not create", dir))?;
    }
    std::fs::write(&file, contents).map_err(|error| context(&error, "could not write", &file))?;
    remove_legacy_entry()?;
    Ok(file.display().to_string())
}

/// Removes the login entry; whether there was one.
pub fn disable() -> io::Result<bool> {
    if cfg!(windows) {
        return Ok(reg(&["delete", RUN_KEY, "/v", NAME, "/f"])?
            .status
            .success());
    }
    let file = entry_file()?;
    let removed = match std::fs::remove_file(&file) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(context(&error, "could not remove", &file)),
    };
    Ok(remove_legacy_entry()? || removed)
}

/// Whether a login entry is there.
pub fn is_enabled() -> io::Result<bool> {
    Ok(if cfg!(windows) {
        reg(&["query", RUN_KEY, "/v", NAME])?.status.success()
    } else {
        entry_file()?.is_file() || legacy_entry_file()?.is_some_and(|file| file.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_point_at_the_daemon() {
        let daemon = Path::new("/opt/imperium/imperium-core");
        assert!(
            launch_agent(daemon)
                .unwrap()
                .contains("<string>/opt/imperium/imperium-core</string>")
        );
        assert!(
            desktop_entry(daemon)
                .unwrap()
                .contains("Exec=\"/opt/imperium/imperium-core\"\n")
        );
        let windows = windows_command(Path::new(r"C:\Imperium\imperium-core.exe")).unwrap();
        assert!(
            windows.contains(r"-FilePath 'C:\Imperium\imperium-core.exe'"),
            "{windows}"
        );
        assert!(windows.contains("-WindowStyle Hidden"));
    }

    #[test]
    fn a_windows_path_with_wildcard_characters_names_only_itself() {
        let command = windows_command(Path::new(r"C:\a[1]\b`c\imperium-core.exe")).unwrap();
        assert!(
            command.contains(r"-FilePath 'C:\a`[1`]\b``c\imperium-core.exe'"),
            "{command}"
        );
    }

    #[test]
    fn a_path_with_markup_stays_one_plist_string() {
        let plist = launch_agent(Path::new("/opt/a&b/</string><string>-x/imperium-core")).unwrap();
        assert!(
            plist.contains(
                "<array><string>/opt/a&amp;b/&lt;/string&gt;&lt;string&gt;-x/imperium-core</string></array>"
            ),
            "{plist}"
        );
        assert_eq!(plist.matches("<string>").count(), 2, "{plist}");
    }

    #[test]
    fn a_path_with_quotes_and_field_codes_stays_one_exec_argument() {
        let entry =
            desktop_entry(Path::new(r#"/opt/x" --evil "$HOME`id`\%f/imperium-core"#)).unwrap();
        let exec = entry
            .lines()
            .find_map(|line| line.strip_prefix("Exec="))
            .unwrap();
        assert_eq!(
            exec,
            r#""/opt/x\\" --evil \\"\\$HOME\\`id\\`\\\\%%f/imperium-core""#
        );
        // One Exec line, and nothing else was added to the entry.
        assert_eq!(entry.lines().count(), 6, "{entry}");
    }

    #[test]
    fn a_path_with_quotes_stays_one_powershell_string() {
        let command = windows_command(Path::new(r"C:\it's\‘x’\imperium-core.exe")).unwrap();
        assert!(
            command.contains(r"-FilePath 'C:\it''s\‘‘x’’\imperium-core.exe'"),
            "{command}"
        );
        assert!(windows_command(Path::new(r#"C:\a"b\imperium-core.exe"#)).is_err());
    }

    #[test]
    fn a_path_with_a_line_break_is_not_written() {
        let daemon = Path::new("/opt/x\nX-Evil=1/imperium-core");
        assert!(desktop_entry(daemon).is_err());
        assert!(launch_agent(daemon).is_err());
        assert!(windows_command(daemon).is_err());
    }

    #[test]
    fn only_a_lasting_imperium_core_can_start_at_login() {
        let daemon = Path::new("/opt/imperium/imperium-core");
        assert!(support(daemon, None, false).is_ok());
        assert!(support(daemon, None, true).is_err());
        assert!(
            support(
                Path::new("/tmp/.mount_Imp1/usr/bin/imperium-core"),
                None,
                false
            )
            .is_err()
        );
        assert!(support(daemon, Some(Path::new("/opt/imperium")), false).is_err());
        assert!(support(Path::new("/opt/imperium/something"), None, false).is_err());
    }
}
