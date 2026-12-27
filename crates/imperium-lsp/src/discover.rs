//! Which server serves a file, and how to start it without a shell: a native program from the
//! search path, or the real `node` with an installed package's own script. Nothing here runs a
//! process, and nothing inside the project folder is ever chosen.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use crate::inside;

#[derive(Debug, Clone, Deserialize)]
pub struct NpmPackage {
    pub package: String,
    pub bin: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Server {
    pub id: String,
    pub language: String,
    pub extensions: Vec<String>,
    pub program: String,
    #[serde(default)]
    pub npm: Option<NpmPackage>,
    #[serde(default)]
    pub args: Vec<String>,
    /// The command a user runs to install it: shown, never run here.
    #[serde(default)]
    pub install: Option<String>,
}

/// The built-in servers.
#[must_use]
pub fn catalog() -> Vec<Server> {
    serde_json::from_str(include_str!("../catalog/servers.json")).unwrap_or_default()
}

#[must_use]
pub fn server_for(path: &Path) -> Option<Server> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    catalog()
        .into_iter()
        .find(|server| server.extensions.contains(&extension))
}

/// The entries of a `PATH` value that are absolute and outside the project.
#[must_use]
pub fn search_path(path_var: &OsStr, project: &Path) -> Vec<PathBuf> {
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute() && !inside(project, dir))
        .collect()
}

/// The program named `name` in `dirs`. On Windows only an `.exe`: a `.cmd` or `.bat` would run
/// through `cmd.exe`.
#[must_use]
pub fn find(name: &str, dirs: &[PathBuf], project: &Path) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    dirs.iter()
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file() && runnable(path, project))
}

/// Whether a program or script at `path` may be started: absolute, and outside the project.
#[must_use]
pub fn runnable(path: &Path, project: &Path) -> bool {
    path.is_absolute() && !inside(project, path)
}

/// `npm-cli.js` of the installation `node` belongs to; a copy elsewhere is refused.
#[must_use]
pub fn npm_cli(node: &Path) -> Option<PathBuf> {
    let node = node.canonicalize().ok()?;
    let folder = node.parent()?;
    let installation = if cfg!(windows) {
        folder.to_path_buf()
    } else {
        folder.parent()?.to_path_buf()
    };
    let relative: &str = if cfg!(windows) {
        "node_modules/npm/bin/npm-cli.js"
    } else {
        "lib/node_modules/npm/bin/npm-cli.js"
    };
    let cli = installation.join(relative);
    (cli.is_file() && inside(&installation, &cli)).then_some(cli)
}

fn climbs(path: &Path) -> bool {
    path.components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
}

/// The script `npm.bin` names in the package installed under the global `root`.
///
/// # Errors
/// When the package is missing, or its `bin` leads out of the package or into the project.
pub fn package_script(root: &Path, npm: &NpmPackage, project: &Path) -> Result<PathBuf, String> {
    let folder = root.join(&npm.package);
    let manifest = std::fs::read_to_string(folder.join("package.json"))
        .map_err(|_| format!("{} is not installed", npm.package))?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest)
        .map_err(|_| format!("{} has an unreadable package.json", npm.package))?;
    let bin = &manifest["bin"];
    let relative = bin
        .as_str()
        .or_else(|| bin[npm.bin.as_str()].as_str())
        .ok_or_else(|| format!("{} has no {} program", npm.package, npm.bin))?;
    let relative = Path::new(relative);
    let script = folder.join(relative);
    if climbs(relative) || !inside(&folder, &script) || !runnable(&script, project) {
        return Err(format!(
            "{}'s program leads out of its package",
            npm.package
        ));
    }
    if !script.is_file() {
        return Err(format!("{}'s program is missing", npm.package));
    }
    Ok(script)
}

/// Whether an npm shim's text names the package's own script.
#[must_use]
pub fn shim_agrees(shim: &str, npm: &NpmPackage, script: &Path) -> bool {
    let shim = shim.replace('\\', "/");
    let script = script.to_string_lossy().replace('\\', "/");
    script
        .rfind(&format!("/{}/", npm.package))
        .is_some_and(|at| shim.contains(&script[at + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_loads_and_a_climbing_bin_is_refused() {
        assert!(server_for(Path::new("a.rs")).is_some());
        let root = std::env::temp_dir().join(format!("lsp-bin-{}", std::process::id()));
        let project = root.join("project");
        let package = root.join("global").join("pkg");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(root.join("outside.js"), "").unwrap();
        let npm = NpmPackage {
            package: "pkg".into(),
            bin: "pkg".into(),
        };
        std::fs::write(
            package.join("package.json"),
            r#"{"bin":"../../outside.js"}"#,
        )
        .unwrap();
        assert!(package_script(&root.join("global"), &npm, &project).is_err());
        std::fs::write(package.join("package.json"), r#"{"bin":{"pkg":"cli.js"}}"#).unwrap();
        std::fs::write(package.join("cli.js"), "").unwrap();
        let script = package_script(&root.join("global"), &npm, &project).unwrap();
        assert!(shim_agrees("node %dp0%\\pkg\\cli.js", &npm, &script));
        assert!(!shim_agrees("node evil.js", &npm, &script));
        assert_eq!(
            search_path(OsStr::new("."), &project),
            Vec::<PathBuf>::new()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
