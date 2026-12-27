//! The project files that decide what code a language server runs: build scripts, manifests and
//! tool configuration. A change to one, not made by the user's own save, pauses the servers.

use std::path::{Component, Path, PathBuf};

/// A walk stops here; a larger project is compared over the files found first.
const MAX_ENTRIES: usize = 50_000;

/// Not walked: of `node_modules`, only the lock file and what a server loads are listed.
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
        || (name.starts_with("tsconfig") && name.ends_with(".json"))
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
    let mut modules = Vec::new();
    let mut plugins = Vec::new();
    'walk: while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            if kind.is_dir() {
                if entry.file_name() == "node_modules" {
                    modules.push(path.clone());
                } else if !SKIPPED.iter().any(|name| entry.file_name() == *name) {
                    folders.push(path.clone());
                }
            } else if affects_build(relative) {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.ends_with(".json")
                    && (name.starts_with("tsconfig") || name.starts_with("jsconfig"))
                {
                    plugins.extend(plugin_names(&path));
                }
                found.push(relative.to_path_buf());
            }
        }
    }
    loaded(root, &modules, &plugins, &mut found);
    let lock = Path::new("node_modules").join(".package-lock.json");
    if root.join(&lock).is_file() {
        found.push(lock);
    }
    found
}

/// The names under `plugins` in a `tsconfig.json`, which may hold comments.
fn plugin_names(config: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(config).unwrap_or_default();
    let mut names = Vec::new();
    for list in text.split("\"plugins\"").skip(1) {
        let list = list.split(']').next().unwrap_or_default();
        for after in list.split("\"name\"").skip(1) {
            if let Some(name) = after.split('"').nth(1)
                && !name.contains("..")
                && !name.starts_with(['/', '\\'])
                && !name.contains(':')
            {
                names.push(name.to_owned());
            }
        }
    }
    names
}

/// The code a TypeScript server loads from these `node_modules` folders: the compiler and the
/// configured plugins. A linked package (pnpm) is followed.
fn loaded(root: &Path, modules: &[PathBuf], plugins: &[String], found: &mut Vec<PathBuf>) {
    let mut seen = 0;
    let packages = modules.iter().flat_map(|modules| {
        std::iter::once(modules.join("typescript").join("lib"))
            .chain(plugins.iter().map(|name| modules.join(name)))
    });
    let mut folders: Vec<PathBuf> = packages.collect();
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return;
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if entry.file_name() != "node_modules" {
                    folders.push(path);
                }
            } else if path
                .extension()
                .is_some_and(|ext| ext == "js" || ext == "cjs" || ext == "mjs")
                && let Ok(relative) = path.strip_prefix(root)
            {
                found.push(relative.to_path_buf());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compiler_and_the_configured_plugins_are_listed() {
        let root = std::env::temp_dir().join(format!("lsp-loaded-{}", std::process::id()));
        for folder in ["node_modules/typescript/lib", "node_modules/my-plugin"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let config = r#"{ "compilerOptions": { "plugins": [{ "name": "my-plugin" }] } }"#;
        std::fs::write(root.join("tsconfig.json"), config).unwrap();
        std::fs::write(root.join("node_modules/typescript/lib/tsserver.js"), "a").unwrap();
        std::fs::write(root.join("node_modules/my-plugin/index.js"), "a").unwrap();
        let found = scan(&root);
        for path in [
            "node_modules/typescript/lib/tsserver.js",
            "node_modules/my-plugin/index.js",
        ] {
            assert!(found.iter().any(|file| file == Path::new(path)), "{path}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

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
