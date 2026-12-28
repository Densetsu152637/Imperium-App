//! Keeping llama.cpp's own build up to date. llama.cpp has no updater, so Imperium reads the
//! latest release of `ggml-org/llama.cpp` from GitHub (a check made at most once a day, kept in
//! `runtimes/llama.cpp/update-check.json`, and never downloading anything), plans which build
//! suits this machine and what it costs ([`plan`]), and decides where an update of a
//! `llama-server` the user keeps outside Imperium's folders goes: in a sibling folder, never
//! over the user's own ([`beside`]).
//!
//! Downloads are verified against the SHA-256 digests the release lists for each asset, from
//! addresses under `https://api.github.com/repos/ggml-org/llama.cpp/releases/assets/` only; an
//! asset without a digest is refused.

use std::path::{Path, PathBuf};

pub use imperium_api::time::unix_secs as now_s;
use serde::{Deserialize, Serialize};

use crate::hardware::Hardware;
use crate::runtime::{
    InstallError, Release, check_origin, expected_sha256, packs_for, ref_build, releases_root,
    select, valid_ref,
};

/// Where the builds come from, as the user is shown it.
pub const SOURCE: &str = "github.com/ggml-org/llama.cpp";
/// How long a check stays current: one a day at most.
pub const CHECK_INTERVAL_S: u64 = 24 * 60 * 60;
const CACHE_FILE: &str = "update-check.json";

/// What the last successful check read, kept between runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checked {
    /// Unix seconds.
    pub checked_at: u64,
    pub release: Release,
}

fn cache_path(data_dir: &Path) -> PathBuf {
    releases_root(data_dir).join(CACHE_FILE)
}

/// The last check; `None` before the first, or when the file is unreadable or names a release
/// that is not a plain build.
pub fn read_cache(data_dir: &Path) -> Option<Checked> {
    let text = std::fs::read_to_string(cache_path(data_dir)).ok()?;
    let checked: Checked = serde_json::from_str(&text).ok()?;
    valid_ref(&checked.release.tag_name).then_some(checked)
}

/// Keeps `checked`.
pub fn write_cache(data_dir: &Path, checked: &Checked) -> std::io::Result<()> {
    let path = cache_path(data_dir);
    std::fs::create_dir_all(releases_root(data_dir))?;
    let temp = path.with_extension("json.tmp");
    let text = serde_json::to_string(checked).map_err(std::io::Error::other)?;
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, &path)
}

/// Whether the release should be read again at `now`: none was read, or the last was a day ago.
pub fn due(checked: Option<&Checked>, now: u64) -> bool {
    checked.is_none_or(|checked| now.saturating_sub(checked.checked_at) >= CHECK_INTERVAL_S)
}

/// Whether release `latest` is a newer build than `current` (the build number in use, from its
/// `--version` or its folder); `false` when either is unknown.
pub fn newer(latest: &str, current: Option<u64>) -> bool {
    matches!((ref_build(latest), current), (Some(latest), Some(current)) if latest > current)
}

/// What an update installs and costs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The release, such as `b12900`.
    pub release: String,
    /// The build tried first, such as `windows-x64-cuda13`.
    pub pack: String,
    /// Bytes to download for that build (its archive and companions).
    pub bytes: u64,
    /// The files that would be downloaded.
    pub assets: Vec<String>,
    /// Each file with the SHA-256 the release lists for it, as `name sha256:<hex>`: what the
    /// download is verified against, shown with the approval.
    pub digests: Vec<String>,
}

/// The builds to try for an update, best first: those of [`packs_for`], without the CPU build
/// when this machine has a GPU (an update never trades a GPU build for the CPU's).
pub fn update_packs(backend: &str, hardware: &Hardware) -> Vec<String> {
    let mut packs = packs_for(backend, hardware);
    let has_gpu = !hardware.gpus.is_empty() || hardware.unified_memory;
    if has_gpu && packs.iter().any(|pack| !pack.ends_with("-cpu")) {
        packs.retain(|pack| !pack.ends_with("-cpu"));
    }
    packs
}

/// What installing `release` for the first of `packs` it has would download, after checking
/// every build it could try: each asset must have a plain file name, an official address under
/// `api` (normally [`crate::runtime::GITHUB_API`]) and a SHA-256 digest.
pub fn plan(release: &Release, packs: &[String], api: &str) -> Result<Plan, InstallError> {
    if !valid_ref(&release.tag_name) {
        return Err(InstallError::Release(
            release.tag_name.clone(),
            "the release is not a resolved build such as b12180 (a version such as v1.2.0 is read as the build it names)".into(),
        ));
    }
    let mut first: Option<Plan> = None;
    for pack in packs {
        let Some(selection) = select(release, pack) else {
            continue;
        };
        let mut digests = Vec::new();
        for asset in &selection.assets {
            check_origin(api, asset)?;
            digests.push(format!("{} sha256:{}", asset.name, expected_sha256(asset)?));
        }
        if first.is_none() {
            first = Some(Plan {
                release: release.tag_name.clone(),
                pack: pack.clone(),
                bytes: selection.total_bytes(),
                assets: selection
                    .assets
                    .iter()
                    .map(|asset| asset.name.clone())
                    .collect(),
                digests,
            });
        }
    }
    first.ok_or_else(|| InstallError::NoBuild {
        release: release.tag_name.clone(),
        wanted: packs.join(", "),
    })
}

/// The folder an update of the `llama-server` at `server` goes in: the folder that holds its
/// release's folder (`D:/AI-Models/llama.cpp` for `D:/AI-Models/llama.cpp/b12823/bin/llama-server`).
/// Only for a `llama-server` in a folder named like a llama.cpp build (`b12823`, `llama-...`)
/// that has a parent folder of its own.
pub fn beside_container(server: &Path) -> Result<PathBuf, String> {
    let folder = server
        .parent()
        .ok_or_else(|| format!("{} has no folder", server.display()))?;
    let build = if folder
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        folder.parent().unwrap_or(folder)
    } else {
        folder
    };
    let name = build
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ref_build(&name).is_none() && !name.starts_with("llama") {
        return Err(format!(
            "{} is not in a llama.cpp folder (one named like b12823 or llama-...), so there is no \
             sibling folder to put a newer build in",
            server.display()
        ));
    }
    build
        .parent()
        .filter(|container| container.file_name().is_some())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            format!(
                "{} has no folder around its llama.cpp folder to put a newer build beside it",
                server.display()
            )
        })
}

/// The new folder for `release` next to the llama.cpp folder of `server`
/// (`D:/AI-Models/llama.cpp/b12900` for the example of [`beside_container`]).
pub fn beside(server: &Path, release: &str) -> Result<PathBuf, String> {
    if !valid_ref(release) {
        return Err(format!("{release} is not a llama.cpp build such as b12900"));
    }
    beside_container(server).map(|container| container.join(release))
}

#[cfg(test)]
mod tests;
