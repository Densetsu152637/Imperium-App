//! Finding or downloading the `uv` the install uses.

use super::fetch::{Fetch, GITHUB, download_host_ok, sha256_file};
use super::install::{Event, Tools};
use super::plan::{Plan, UvAsset};
use std::path::Path;
use std::path::PathBuf;

/// A program found by walking `dir` at most `depth` folders down.
pub(super) fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_file() && entry.file_name().to_string_lossy() == name {
            return Some(path);
        }
        if depth > 0
            && path.is_dir()
            && let Some(found) = find_file(&path, name, depth - 1)
        {
            return Some(found);
        }
    }
    None
}

pub(super) fn uv_program_name() -> &'static str {
    if cfg!(windows) { "uv.exe" } else { "uv" }
}

/// The folder the pinned uv is unpacked in.
pub fn uv_dir(data_dir: &Path, plan: &Plan) -> PathBuf {
    data_dir.join("runtimes").join("uv").join(&plan.uv_version)
}

/// The pinned uv release, downloaded under `<data>/runtimes/uv/<version>` from its fixed release
/// address, without GitHub's API, and checked against the digest pinned here. A uv on `PATH` is
/// never used: what runs the install is what was verified. Returns its path.
pub(super) fn provide_uv(
    data_dir: &Path,
    plan: &Plan,
    tools: &Tools<'_>,
    on_event: &mut dyn FnMut(Event),
) -> Result<PathBuf, String> {
    let asset = plan
        .uv_asset
        .as_ref()
        .ok_or("uv publishes no build for this machine; the install cannot run here")?;
    on_event(Event::Step(format!(
        "Downloading uv {} (github.com/astral-sh/uv)",
        plan.uv_version
    )));
    let dir = uv_dir(data_dir, plan);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let result = download_uv(&dir, plan, asset, tools);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

pub(super) fn download_uv(
    dir: &Path,
    plan: &Plan,
    asset: &UvAsset,
    tools: &Tools<'_>,
) -> Result<PathBuf, String> {
    fetch_uv(
        dir,
        &plan.uv_version,
        &asset.name,
        &asset.sha256,
        tools.fetch,
    )
}

/// Downloads the uv release asset `name` of `version` into `dir`, checks it against `sha256`,
/// unpacks it and returns the `uv` program. The caller removes `dir` when this fails.
pub(crate) fn fetch_uv(
    dir: &Path,
    version: &str,
    name: &str,
    sha256: &str,
    fetch: &dyn Fetch,
) -> Result<PathBuf, String> {
    let url = format!("{GITHUB}/astral-sh/uv/releases/download/{version}/{name}");
    if !download_host_ok(&url) {
        return Err("uv's release address is not a GitHub address".into());
    }
    let archive = dir.join(name);
    fetch.get(&url, "application/octet-stream", &archive)?;
    let actual = sha256_file(&archive).map_err(|error| error.to_string())?;
    if actual != sha256 {
        return Err(format!(
            "the downloaded {name} has the digest {actual}, not the pinned {sha256}; nothing was installed"
        ));
    }
    crate::runtime::extract(&archive, dir).map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&archive);
    find_file(dir, uv_program_name(), 3).ok_or_else(|| format!("{name} holds no uv"))
}
