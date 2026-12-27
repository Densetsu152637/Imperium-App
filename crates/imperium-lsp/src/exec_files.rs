//! The project files that decide what code a language server runs: build scripts, manifests and
//! tool configuration. A change to one, not made by the user's own save, pauses the servers.

use std::path::{Component, Path, PathBuf};

/// A walk stops here; a larger project is compared over the files found first.
const MAX_ENTRIES: usize = 50_000;

/// Not walked: `node_modules` writes are caught before they land, and its lock file is listed.
const SKIPPED: &[&str] = &[".git", "target", "node_modules"];

const NAMES: &[&str] = &[
    "build.rs",
    "cargo.toml",
    "cargo.lock",
    "rust-analyzer.toml",
    ".rust-analyzer.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "package.json",
    "tsconfig.json",
    "jsconfig.json",
];

/// Whether `relative`, inside the project, is such a file. Case is ignored.
#[must_use]
pub fn affects_build(relative: &Path) -> bool {
    let parts: Vec<String> = relative
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    let Some((name, folders)) = parts.split_last() else {
        return false;
    };
    folders.iter().any(|folder| folder == "node_modules")
        || NAMES.contains(&name.as_str())
        || name.starts_with("eslint.config.")
        || name.starts_with(".eslintrc")
        || (folders.last().is_some_and(|folder| folder == ".cargo")
            && (name == "config" || name == "config.toml"))
}

/// Those files of `root`, relative to it. Links are not followed.
#[must_use]
pub fn scan(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return found;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            if kind.is_dir() {
                if !SKIPPED.iter().any(|name| entry.file_name() == *name) {
                    folders.push(path.clone());
                }
            } else if affects_build(relative) {
                found.push(relative.to_path_buf());
            }
        }
    }
    let lock = Path::new("node_modules").join(".package-lock.json");
    if root.join(&lock).is_file() {
        found.push(lock);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_scripts_and_tool_configuration_count() {
        for path in [
            "build.rs",
            "a/Cargo.toml",
            ".cargo/config.toml",
            "eslint.config.js",
            "node_modules/eslint-plugin-x/index.js",
        ] {
            assert!(affects_build(Path::new(path)), "{path}");
        }
        assert!(!affects_build(Path::new("src/main.rs")));
        assert!(!affects_build(Path::new("config.toml")));
    }
}
