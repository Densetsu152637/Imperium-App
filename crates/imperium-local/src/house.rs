//! The one deployment model Imperium offers: its approved package, what it needs, and whether
//! the files on disk are that package.
//!
//! The package is data (`house_models.json`), and there is none yet: nothing is offered, nothing
//! is downloaded, and nothing loads from the package folder. A package without an `https`
//! address and a SHA-256 for every file is not offered at all. Files are kept only when they hash
//! to the package, and hashed again before each load.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use imperium_api::encoding::hex;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::cursus_runtime::RUNTIME_COMMAND;
use crate::hardware::Hardware;

/// The model id the approved package is served as, and its folder under [`FOLDER`].
pub const ALIAS: &str = "princeps";
/// Where the package is kept, inside the download folder (which is scanned for models).
pub const FOLDER: &str = "house";

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Catalogue {
    #[serde(default)]
    pub packages: Vec<Package>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Package {
    pub alias: String,
    pub name: String,
    /// The `cursus-server` release it runs on ([`crate::cursus_release`]).
    pub runtime: String,
    /// The most tokens one call may use with this package.
    pub context: u32,
    #[serde(default)]
    pub min_ram_bytes: u64,
    #[serde(default)]
    pub min_vram_bytes: u64,
    pub files: Vec<PackageFile>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PackageFile {
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

impl Package {
    /// Whether every file has a plain name, an `https` address and a SHA-256.
    fn sourced(&self) -> bool {
        !self.files.is_empty()
            && self.files.iter().all(|file| {
                crate::runtime::safe_file_name(&file.name)
                    && file.url.starts_with("https://")
                    && file.sha256.len() == 64
                    && file
                        .sha256
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            })
    }

    pub fn size_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

impl Catalogue {
    /// A catalogue that cannot be read offers nothing.
    pub fn parse(text: &str) -> Catalogue {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// The package approved as [`ALIAS`], if it has a source.
    pub fn approved(&self) -> Option<&Package> {
        self.packages
            .iter()
            .find(|package| package.alias == ALIAS && package.sourced())
    }
}

/// The catalogue this program was built with.
pub fn catalogue() -> Catalogue {
    Catalogue::parse(include_str!("house_models.json"))
}

pub fn package_dir(download_dir: &Path) -> PathBuf {
    download_dir.join(FOLDER).join(ALIAS)
}

/// What this computer and its settings lack for `package`, in words; empty when it fits.
/// `runtime` is the installed `cursus-server` release, `context` the configured tokens per call
/// (`None` for `auto`).
pub fn unmet(
    package: &Package,
    hardware: &Hardware,
    runtime: Option<&str>,
    context: Option<u32>,
) -> Vec<String> {
    let gib = |bytes: u64| bytes as f64 / f64::from(1u32 << 30);
    let mut unmet = Vec::new();
    if hardware.ram_total_bytes < package.min_ram_bytes {
        unmet.push(format!(
            "Needs {:.0} GiB of memory; this computer has {:.0} GiB.",
            gib(package.min_ram_bytes),
            gib(hardware.ram_total_bytes)
        ));
    }
    let vram = hardware
        .gpus
        .iter()
        .map(|gpu| gpu.vram_total_bytes)
        .max()
        .unwrap_or(0);
    if vram < package.min_vram_bytes {
        unmet.push(format!(
            "Needs a GPU with {:.0} GiB of memory; this computer has {:.0} GiB.",
            gib(package.min_vram_bytes),
            gib(vram)
        ));
    }
    if runtime != Some(package.runtime.as_str()) {
        unmet.push(format!(
            "Needs cursus-server release {}: run `{RUNTIME_COMMAND} install`.",
            package.runtime
        ));
    }
    if context.is_some_and(|tokens| tokens > package.context) {
        unmet.push(format!(
            "Takes at most {} tokens per call: lower runtime.cursus.context.",
            package.context
        ));
    }
    unmet
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

/// Whether every file of `package` is in `dir` with its approved hash.
pub fn verify(package: &Package, dir: &Path) -> Result<(), String> {
    for file in &package.files {
        let actual = sha256(&dir.join(&file.name))
            .map_err(|_| format!("{} is missing {}", package.name, file.name))?;
        if actual != file.sha256 {
            return Err(format!(
                "{} of {} has changed since it was downloaded; it is not loaded",
                file.name, package.name
            ));
        }
    }
    Ok(())
}

/// Whether a file claims to be the approved package, by being in its folder. A model of the
/// user's own that happens to be called [`ALIAS`] is not one and loads as theirs.
pub fn governed(model_path: &Path) -> bool {
    model_path
        .parent()
        .is_some_and(|dir| dir.ends_with(Path::new(FOLDER).join(ALIAS)))
}

/// The check before a [`governed`] model loads. `runtime` is the version of the `cursus-server`
/// about to run it, `context` the tokens per call it is launched with.
pub fn check_launch(
    catalogue: &Catalogue,
    model_path: &Path,
    runtime: Option<&str>,
    context: u32,
) -> Result<(), String> {
    let package = catalogue
        .approved()
        .ok_or_else(|| format!("no approved package provides {ALIAS}; choose another model"))?;
    if !package.files.iter().any(|file| {
        model_path
            .file_name()
            .is_some_and(|name| name == file.name.as_str())
    }) {
        return Err(format!(
            "this file is not part of the approved {}",
            package.name
        ));
    }
    if runtime != Some(package.runtime.as_str()) {
        return Err(format!(
            "{} needs cursus-server release {}: run `{RUNTIME_COMMAND} update`",
            package.name, package.runtime
        ));
    }
    if context > package.context {
        return Err(format!(
            "{} takes at most {} tokens per call",
            package.name, package.context
        ));
    }
    verify(package, model_path.parent().unwrap_or(Path::new(".")))
}

/// Keeps the downloaded `part` as `target` only if it hashes to `file`; otherwise deletes it.
fn keep(file: &PackageFile, part: &Path, target: &Path) -> Result<(), String> {
    let actual = sha256(part).map_err(|error| format!("{}: {error}", part.display()))?;
    if actual != file.sha256 {
        let _ = fs::remove_file(part);
        return Err(format!(
            "{} did not hash to the approved SHA-256; the download was deleted",
            file.name
        ));
    }
    fs::rename(part, target).map_err(|error| format!("{}: {error}", target.display()))
}

/// Downloads the files of `package` that are not already there and intact into `dir`.
pub async fn install(http: &reqwest::Client, package: &Package, dir: &Path) -> Result<(), String> {
    if !package.sourced() {
        return Err(format!("{} has no source", package.name));
    }
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for file in &package.files {
        let target = dir.join(&file.name);
        if sha256(&target).is_ok_and(|actual| actual == file.sha256) {
            continue;
        }
        let part = dir.join(format!("{}.part", file.name));
        let fail = |error: String| format!("downloading {}: {error}", file.name);
        let response = http
            .get(&file.url)
            .header(
                "User-Agent",
                concat!("imperium/", env!("CARGO_PKG_VERSION")),
            )
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| fail(error.without_url().to_string()))?;
        let mut out = fs::File::create(&part).map_err(|error| fail(error.to_string()))?;
        let mut body = response.bytes_stream();
        let mut written = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|error| fail(error.without_url().to_string()))?;
            written += chunk.len() as u64;
            if written > file.size {
                drop(out);
                let _ = fs::remove_file(&part);
                return Err(fail("larger than the approved file; deleted".into()));
            }
            out.write_all(&chunk)
                .map_err(|error| fail(error.to_string()))?;
        }
        drop(out);
        keep(file, &part, &target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(body: &[u8]) -> Package {
        let text = serde_json::json!({"packages": [{
            "alias": ALIAS, "name": "Fixture", "runtime": "v1", "context": 1000,
            "min_ram_bytes": 1u64 << 30,
            "files": [{"name": "weights.bin", "url": "https://example.invalid/w",
                       "sha256": hex(&Sha256::digest(body)), "size": body.len()}],
        }]})
        .to_string();
        Catalogue::parse(&text).approved().unwrap().clone()
    }

    #[test]
    fn only_a_fully_sourced_package_is_offered() {
        assert!(catalogue().approved().is_none());
        assert!(Catalogue::parse("not json").approved().is_none());
        for (url, sha) in [
            ("", "a".repeat(64)),
            ("http://x", "a".repeat(64)),
            ("https://x", String::new()),
        ] {
            let text = serde_json::json!({"packages": [{"alias": ALIAS, "name": "n", "runtime": "v1",
                "context": 1, "files": [{"name": "w", "url": url, "sha256": sha}]}]});
            assert!(Catalogue::parse(&text.to_string()).approved().is_none());
        }
    }

    #[test]
    fn a_download_with_another_hash_is_deleted_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let file = &package(b"good").files[0].clone();
        let part = dir.path().join("weights.bin.part");
        fs::write(&part, b"evil").unwrap();
        let refused = keep(file, &part, &dir.path().join("weights.bin"));
        assert!(refused.unwrap_err().contains("deleted"));
        assert!(!part.exists());
        assert!(!dir.path().join("weights.bin").exists());
    }

    #[test]
    fn missing_changed_stale_and_long_context_loads_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let package = package(b"good");
        let catalogue = Catalogue {
            packages: vec![package],
        };
        let path = dir.path().join("weights.bin");
        let check = |runtime, context| check_launch(&catalogue, &path, runtime, context);
        assert!(check(Some("v1"), 10).unwrap_err().contains("missing"));
        fs::write(&path, b"evil").unwrap();
        assert!(check(Some("v1"), 10).unwrap_err().contains("changed"));
        fs::write(&path, b"good").unwrap();
        check(Some("v1"), 10).unwrap();
        assert!(check(Some("v0"), 10).is_err());
        assert!(check(None, 10).is_err());
        assert!(check(Some("v1"), 2000).is_err());
        assert!(check_launch(&Catalogue::default(), &path, Some("v1"), 10).is_err());
    }

    #[test]
    fn only_the_package_folder_is_governed() {
        let inside = package_dir(Path::new("/d")).join("w.safetensors");
        assert!(governed(&inside));
        assert!(check_launch(&Catalogue::default(), &inside, Some("v1"), 10).is_err());
        // The user's own files, also one named like the package.
        assert!(!governed(Path::new("/m/princeps.gguf")));
        assert!(!governed(Path::new("/models/princeps/p.safetensors")));
    }
}
