//! The interface's own files: settings, panel layout, and the last-known sessions it shows while
//! the daemon is away. They live in Imperium's config folder under `desktop/`, beside the
//! daemon's `config.toml`, rather than in the webview's storage or the installer's app-data
//! folder, so they survive updates, reinstalls, and uninstalls.

use std::path::PathBuf;

use imperium_config::Paths;

/// Where the documents live.
fn folder() -> Result<PathBuf, String> {
    Paths::from_env()
        .map(|paths| paths.config_dir().join("desktop"))
        .map_err(|error| error.to_string())
}

/// A document's file. Names are plain words, so a name can never reach outside the folder.
fn file(name: &str) -> Result<PathBuf, String> {
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !plain {
        return Err(format!("not a document name: {name:?}"));
    }
    Ok(folder()?.join(format!("{name}.json")))
}

/// The document's text, or `None` if it was never saved.
#[tauri::command]
pub fn store_read(name: String) -> Result<Option<String>, String> {
    match std::fs::read_to_string(file(&name)?) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// Replaces the document. The text goes to a temporary file first and is then renamed over the
/// old one, so a crash mid-write never leaves half a file.
#[tauri::command]
pub fn store_write(name: String, contents: String) -> Result<(), String> {
    let path = file(&name)?;
    let dir = folder()?;
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, contents).map_err(|error| error.to_string())?;
    std::fs::rename(&partial, &path).map_err(|error| error.to_string())
}

/// The theme saved in the settings (`"light"`, `"dark"`, or `"system"`), if there is one. Read
/// before the window is shown, so its native background matches the interface and never paints
/// white first.
pub fn saved_theme() -> Option<&'static str> {
    theme_in(&folder().ok()?)
}

/// The theme in `settings.json` under `dir`; only the three known values count.
fn theme_in(dir: &std::path::Path) -> Option<&'static str> {
    let text = std::fs::read_to_string(dir.join("settings.json")).ok()?;
    let settings: serde_json::Value = serde_json::from_str(&text).ok()?;
    match settings.get("theme")?.as_str()? {
        "light" => Some("light"),
        "dark" => Some("dark"),
        "system" => Some("system"),
        _ => None,
    }
}

/// The palette saved for a theme (`"darkPalette"` or `"lightPalette"` in the settings), if there
/// is one. Read with the theme, before the window is shown; `main.rs` maps the names it knows to
/// colours and takes any other as the default.
pub fn saved_palette(key: &str) -> Option<String> {
    palette_in(&folder().ok()?, key)
}

/// The string under `key` in `settings.json` under `dir`.
fn palette_in(dir: &std::path::Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("settings.json")).ok()?;
    let settings: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(settings.get(key)?.as_str()?.to_owned())
}

/// Whether the settings choose Imperium's own window frame (`"windowFrame": "imperium"`). Read
/// before the window is built; a missing, unreadable or unknown value gives the system frame.
pub fn saved_imperium_frame() -> bool {
    folder().is_ok_and(|dir| imperium_frame_in(&dir))
}

/// The frame choice in `settings.json` under `dir`.
fn imperium_frame_in(dir: &std::path::Path) -> bool {
    std::fs::read_to_string(dir.join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|settings| {
            settings.get("windowFrame").and_then(|frame| frame.as_str()) == Some("imperium")
        })
}

/// A slider saved in the settings (`"windowTransparency"` or `"glassTransparency"`) as a fraction
/// from 0 to 1, if there is one; the app's own *Reduced* transparency makes both 0.
pub fn saved_fraction(key: &str) -> Option<f64> {
    fraction_in(&folder().ok()?, key)
}

/// The number under `key` in `settings.json` under `dir`, held to 0 to 1; 0 when the document's
/// transparency is `"reduced"`.
fn fraction_in(dir: &std::path::Path, key: &str) -> Option<f64> {
    let text = std::fs::read_to_string(dir.join("settings.json")).ok()?;
    let settings: serde_json::Value = serde_json::from_str(&text).ok()?;
    let value = settings
        .get(key)?
        .as_f64()
        .filter(|value| value.is_finite())?;
    let reduced = settings.get("transparency").and_then(|mode| mode.as_str()) == Some("reduced");
    Some(if reduced { 0.0 } else { value.clamp(0.0, 1.0) })
}

/// The largest transcript the shell will save.
const EXPORT_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Whether `filename` is a plain `.md`, `.json` or `.imperium-session` name (a suggestion for the save dialog, never
/// a path) and `contents` is a size worth saving; returns the extension.
fn check_export(filename: &str, contents: &[u8]) -> Result<&'static str, String> {
    let extension = if filename.ends_with(".imperium-session") {
        "imperium-session"
    } else if filename.ends_with(".md") {
        "md"
    } else if filename.ends_with(".json") {
        "json"
    } else {
        return Err(format!("not an export file name: {filename:?}"));
    };
    let plain = filename.len() <= 120
        && !filename.starts_with('.')
        && filename.chars().all(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        });
    if !plain {
        return Err(format!("not an export file name: {filename:?}"));
    }
    if contents.len() > EXPORT_MAX_BYTES {
        return Err("the transcript is too large to save".into());
    }
    Ok(extension)
}

/// What to ask before saving a transcript the daemon warned about, if anything. The question is
/// asked here, in the shell, as a guard for the user rather than a security boundary: the warning
/// is passed in by the page, which can send none, so a missing warning is not a promise that the
/// transcript is clean.
fn confirmation(warning: Option<&str>) -> Option<String> {
    let warning = warning?.trim();
    (!warning.is_empty()).then(|| format!("{warning}\n\nSave it anyway?"))
}

/// Saves an exported transcript: asks first when the daemon `warning`ed that it looks like it
/// holds a credential, then opens the save dialog itself, suggesting `filename`, and writes
/// `contents` to the one path the user picks there. Returns false when either was cancelled.
/// The page cannot choose where the file goes, so it cannot write anywhere on its own (it can,
/// though, pass `warning: null` to skip the question).
#[tauri::command]
pub async fn save_export(
    app: tauri::AppHandle,
    filename: String,
    contents: String,
    warning: Option<String>,
    // A session bundle is not text: its bytes are sent here instead of `contents`.
    bytes: Option<Vec<u8>>,
) -> Result<bool, String> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let contents = bytes.unwrap_or_else(|| contents.into_bytes());
    let extension = check_export(&filename, &contents)?;
    if let Some(question) = confirmation(warning.as_deref()) {
        let asker = app.clone();
        let proceed = tauri::async_runtime::spawn_blocking(move || {
            asker
                .dialog()
                .message(question)
                .title("Export transcript")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "Save anyway".into(),
                    "Cancel".into(),
                ))
                .blocking_show()
        })
        .await
        .map_err(|error| error.to_string())?;
        if !proceed {
            return Ok(false);
        }
    }
    let label = if extension == "imperium-session" {
        "Session bundle"
    } else if extension == "json" {
        "JSON"
    } else {
        "Markdown"
    };
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Export transcript")
            .set_file_name(&filename)
            .add_filter(label, &[extension])
            .blocking_save_file()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(path) = chosen else {
        return Ok(false);
    };
    let path = path.into_path().map_err(|error| error.to_string())?;
    std::fs::write(path, contents).map_err(|error| error.to_string())?;
    Ok(true)
}

/// The folder, so the interface can tell the user where their settings are.
#[tauri::command]
pub fn store_folder() -> Result<String, String> {
    folder().map(|dir| dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_are_documents() {
        assert!(file("settings").is_ok());
        assert!(file("layout-2").is_ok());
        for bad in ["", "../config", "a/b", "Settings", "x.json", "a\\b"] {
            assert!(file(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_missing_unreadable_or_unknown_frame_value_keeps_the_system_frame() {
        let dir = std::env::temp_dir().join(format!("imperium-frame-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!imperium_frame_in(&dir), "no file");
        for text in [
            "not json",
            r#"{}"#,
            r#"{"windowFrame":"system"}"#,
            r#"{"windowFrame":"Imperium"}"#,
            r#"{"windowFrame":"later"}"#,
            r#"{"windowFrame":true}"#,
            r#"["imperium"]"#,
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(!imperium_frame_in(&dir), "{text}");
        }
        std::fs::write(&path, r#"{"windowFrame":"imperium"}"#).unwrap();
        assert!(imperium_frame_in(&dir));
        // Unreadable: a folder where the file should be.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(!imperium_frame_in(&dir), "unreadable");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_saved_theme_is_one_of_the_three_known_values() {
        let dir = std::env::temp_dir().join(format!("imperium-theme-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(theme_in(&dir), None, "no file");
        for (text, want) in [
            (r#"{"theme":"light","version":1}"#, Some("light")),
            (r#"{"theme":"dark"}"#, Some("dark")),
            (r#"{"theme":"system"}"#, Some("system")),
            (r#"{"theme":"</script>"}"#, None),
            (r#"{"theme":3}"#, None),
            (r#"{"uiScale":1}"#, None),
            ("not json", None),
        ] {
            std::fs::write(dir.join("settings.json"), text).unwrap();
            assert_eq!(theme_in(&dir), want, "{text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_saved_palette_is_the_string_under_its_key() {
        let dir =
            std::env::temp_dir().join(format!("imperium-palette-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(palette_in(&dir, "darkPalette"), None, "no file");
        std::fs::write(
            dir.join("settings.json"),
            r#"{"theme":"dark","darkPalette":"ember","lightPalette":3}"#,
        )
        .unwrap();
        assert_eq!(palette_in(&dir, "darkPalette").as_deref(), Some("ember"));
        assert_eq!(palette_in(&dir, "lightPalette"), None, "not a string");
        std::fs::write(dir.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(palette_in(&dir, "darkPalette"), None, "an older document");
        std::fs::write(dir.join("settings.json"), "not json").unwrap();
        assert_eq!(palette_in(&dir, "darkPalette"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_saved_slider_is_a_fraction_and_reduced_transparency_makes_it_zero() {
        let dir = std::env::temp_dir().join(format!("imperium-slider-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(fraction_in(&dir, "glassTransparency"), None, "no file");
        for (text, want) in [
            (r#"{"glassTransparency":0.8}"#, Some(0.8)),
            (r#"{"glassTransparency":0}"#, Some(0.0)),
            (r#"{"glassTransparency":7}"#, Some(1.0)),
            (r#"{"glassTransparency":-2}"#, Some(0.0)),
            (
                r#"{"glassTransparency":0.8,"transparency":"reduced"}"#,
                Some(0.0),
            ),
            (
                r#"{"glassTransparency":0.8,"transparency":"glass"}"#,
                Some(0.8),
            ),
            (r#"{"glassTransparency":"0.8"}"#, None),
            (r#"{"theme":"dark"}"#, None),
            ("not json", None),
        ] {
            std::fs::write(dir.join("settings.json"), text).unwrap();
            assert_eq!(fraction_in(&dir, "glassTransparency"), want, "{text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_a_warned_export_is_confirmed_first() {
        assert_eq!(confirmation(None), None);
        assert_eq!(confirmation(Some("  \n")), None);
        let question = confirmation(Some("Looks like a GitHub token.")).unwrap();
        assert!(question.starts_with("Looks like a GitHub token."));
        assert!(question.ends_with("Save it anyway?"));
    }

    #[test]
    fn exports_take_only_plain_md_and_json_names_of_a_sane_size() {
        assert_eq!(check_export("fix-the-parser.md", b"# x"), Ok("md"));
        assert_eq!(check_export("session.json", b"{}"), Ok("json"));
        assert_eq!(
            check_export("s.imperium-session", b"PK"),
            Ok("imperium-session")
        );
        for bad in [
            "",
            "notes.txt",
            "../x.md",
            "a/b.md",
            "a\\b.json",
            "C:evil.md",
            ".hidden.md",
            "bad\u{0}.md",
            "x.md.exe",
        ] {
            assert!(check_export(bad, b"x").is_err(), "{bad:?}");
        }
        assert!(check_export(&format!("{}.md", "a".repeat(200)), b"x").is_err());
        let huge = "x".repeat(EXPORT_MAX_BYTES + 1);
        assert!(check_export("big.md", huge.as_bytes()).is_err());
    }
}
