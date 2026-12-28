//! Installing a released `cursus-server`, checked against the pin Imperium ships.
//!
//! The pin ([`PinFile`], `cursus_pin.json`) names one release, the SHA-256 of each of its archives
//! and the releases withdrawn since. It names no release yet, so every install refuses. An
//! archive is used only when its bytes hash to both the pin and the digest GitHub publishes for
//! it, and it is unpacked by the extractor the llama.cpp installer uses ([`crate::archive`]).
//! Every file of the unpacked build (the server, its NVRTC libraries and builtins) is recorded
//! with its hash; a launch opens each through a handle it keeps while the server runs and
//! refuses a changed, missing or extra file, and a revoked release.
//!
//! Nothing here runs by itself: only `imperium runtime cursus install` and `update`, at a terminal,
//! reach [`place`]. A build the user approved with `runtime cursus use` is used before this one.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::caller::Verdict;
use crate::cursus_runtime::{
    self, Approval, RUNTIME_COMMAND, Verified, hash, open_held, runtime_command,
};
use crate::runtime::{Asset, Release, content_root, expected_sha256};

/// The installed release's record, in [`cursus_runtime::runtime_dir`].
pub const RECORD: &str = "release.json";

/// Why nothing can be installed.
pub const NO_PIN: &str = concat!(
    "this Imperium pins no cursus-server release, so none is downloaded or installed; approve a \
     build of your own with `",
    runtime_command!(),
    " use <path>`"
);

/// The pin as shipped.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PinFile {
    #[serde(default)]
    pub release: Option<Pin>,
    /// Release tags that are no longer installed or launched.
    #[serde(default)]
    pub revoked: Vec<String>,
}

/// The one release Imperium approves.
#[derive(Debug, Clone, Deserialize)]
pub struct Pin {
    /// `owner/name` on GitHub.
    pub repository: String,
    pub tag: String,
    pub assets: Vec<PinAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PinAsset {
    /// As [`crate::hardware::platform`] names this machine.
    pub platform: String,
    pub name: String,
    pub sha256: String,
    /// Whether the build runs on CUDA.
    #[serde(default)]
    pub cuda: bool,
}

/// The pin this program was built with; one that cannot be read pins nothing.
pub fn pin_file() -> PinFile {
    serde_json::from_str(include_str!("cursus_pin.json")).unwrap_or_default()
}

impl PinFile {
    /// The pinned release and its archives for `platform`, or why there is nothing to install.
    pub fn select(&self, platform: &str) -> Result<(&Pin, Vec<&PinAsset>), String> {
        let pin = self.release.as_ref().ok_or(NO_PIN)?;
        if !crate::runtime::safe_file_name(&pin.tag) {
            return Err(NO_PIN.to_string());
        }
        if self.revoked.contains(&pin.tag) {
            return Err(revoked(&pin.tag));
        }
        let assets: Vec<_> = pin
            .assets
            .iter()
            .filter(|asset| asset.platform == platform)
            .collect();
        if assets.is_empty() {
            return Err(format!("{} has no cursus-server for {platform}", pin.tag));
        }
        Ok((pin, assets))
    }
}

fn revoked(tag: &str) -> String {
    format!(
        "cursus-server {tag} was withdrawn; it is not installed or run. Run `{RUNTIME_COMMAND} \
         update` once a newer release is pinned"
    )
}

/// What was installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub tag: String,
    #[serde(default)]
    pub cuda: bool,
    pub installed_at: u64,
    /// Who the install could be told to run for.
    #[serde(default)]
    pub caller: Verdict,
    /// Every file of the build: path inside its folder, SHA-256, size.
    pub files: Vec<(String, String, u64)>,
}

/// Where release `tag` is unpacked.
pub fn build_dir(data_dir: &Path, tag: &str) -> PathBuf {
    cursus_runtime::runtime_dir(data_dir)
        .join("release")
        .join(tag)
}

/// The installed release, if one is recorded.
pub fn installed(data_dir: &Path) -> Result<Option<Installed>, String> {
    let record = cursus_runtime::runtime_dir(data_dir).join(RECORD);
    let text = match fs::read_to_string(&record) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", record.display())),
    };
    let installed: Installed = serde_json::from_str(&text)
        .map_err(|error| format!("{} is damaged: {error}", record.display()))?;
    if !crate::runtime::safe_file_name(&installed.tag) {
        return Err(format!("{} is damaged: bad release name", record.display()));
    }
    Ok(Some(installed))
}

/// The pinned release waiting for the user: one that is not the installed one. Nothing installs
/// it until the user runs `runtime cursus update`; with `runtime.cursus.update = "off"` it is not
/// mentioned either.
pub fn waiting(file: &PinFile, installed: Option<&Installed>, update: &str) -> Option<String> {
    let pin = file.release.as_ref()?;
    let current = installed?;
    (update == "ask" && current.tag != pin.tag && !file.revoked.contains(&pin.tag))
        .then(|| pin.tag.clone())
}

/// The release as GitHub lists it, for the digests and addresses of its assets. Only the release
/// the pin names is read, and only assets served under its repository are kept.
pub async fn fetch(http: &reqwest::Client, api: &str, pin: &Pin) -> Result<Release, String> {
    let repository = format!("{}/repos/{}", api.trim_end_matches('/'), pin.repository);
    let request = http
        .get(format!("{repository}/releases/tags/{}", pin.tag))
        .header("Accept", "application/vnd.github+json")
        .header(
            "User-Agent",
            concat!("imperium/", env!("CARGO_PKG_VERSION")),
        );
    let response = crate::runtime::github::send(request).await?;
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    let mut release: Release = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if release.tag_name != pin.tag {
        return Err(format!(
            "GitHub answered for another release than {}",
            pin.tag
        ));
    }
    let prefix = format!("{repository}/releases/assets/");
    release.assets.retain(|asset| {
        crate::runtime::safe_file_name(&asset.name) && asset.url.starts_with(&prefix)
    });
    Ok(release)
}

/// The asset of `release` the pin names as `pinned`, when GitHub's digest agrees with the pin.
/// Checked before anything is downloaded.
pub fn matching<'a>(release: &'a Release, pinned: &PinAsset) -> Result<&'a Asset, String> {
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == pinned.name)
        .ok_or_else(|| format!("{} is not an asset of the release", pinned.name))?;
    let published = expected_sha256(asset).map_err(|error| error.to_string())?;
    if published != pinned.sha256 {
        return Err(format!(
            "GitHub's digest of {} is not the pinned one; refusing it",
            pinned.name
        ));
    }
    Ok(asset)
}

/// Downloads the pinned archives into `into`, each checked against the pin's and GitHub's digest
/// before the download starts and against GitHub's as it arrives ([`place`] hashes it again).
pub async fn download(
    http: &reqwest::Client,
    release: &Release,
    assets: &[&PinAsset],
) -> Result<(tempfile::TempDir, Vec<PathBuf>), String> {
    let into = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut archives = Vec::new();
    for pinned in assets {
        let asset = matching(release, pinned)?;
        let file = into.path().join(&asset.name);
        crate::runtime::download(http, asset, &file, &|_| {}, 0)
            .await
            .map_err(|error| error.to_string())?;
        archives.push(file);
    }
    Ok((into, archives))
}

/// Installs the pinned release from `archives` (downloaded, named as the pin names them) into
/// the data folder. Every check comes first: a refusal leaves what was installed as it was.
pub fn place(
    data_dir: &Path,
    file: &PinFile,
    platform: &str,
    release: &Release,
    archives: &[PathBuf],
    installed_at: u64,
    caller: Verdict,
) -> Result<Installed, String> {
    let (pin, assets) = file.select(platform)?;
    let runtime = cursus_runtime::runtime_dir(data_dir);
    let releases = runtime.join("release");
    let fail = |path: &Path| {
        let path = path.display().to_string();
        move |error: std::io::Error| format!("{path}: {error}")
    };
    fs::create_dir_all(&releases).map_err(fail(&releases))?;
    let staging = tempfile::tempdir_in(&releases).map_err(fail(&releases))?;
    let unpacked = staging.path().join("unpacked");
    for pinned in &assets {
        matching(release, pinned)?;
        let archive = archives
            .iter()
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name == pinned.name.as_str())
            })
            .ok_or_else(|| format!("{} was not downloaded", pinned.name))?;
        let mut held = open_held(archive).map_err(fail(archive))?;
        let (_, sha256) = hash(&mut held).map_err(fail(archive))?;
        if sha256 != pinned.sha256 {
            return Err(format!(
                "{} does not hash to the pinned SHA-256; refusing it",
                pinned.name
            ));
        }
        crate::archive::extract(archive, &unpacked).map_err(|error| error.to_string())?;
    }
    let built = content_root(&unpacked);
    let files = crate::runtime_shared::tree_digests(&built).map_err(fail(&built))?;
    if !files
        .iter()
        .any(|(path, ..)| path == cursus_runtime::exe_name())
    {
        return Err(format!(
            "the release holds no {}",
            cursus_runtime::exe_name()
        ));
    }
    let record = Installed {
        tag: pin.tag.clone(),
        cuda: assets.iter().any(|asset| asset.cuda),
        installed_at,
        caller,
        files,
    };
    let text = serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?;
    let target = build_dir(data_dir, &pin.tag);
    // A build of the same release is moved aside whole (on Windows this fails while a server
    // runs from it), and put back if the new one cannot take its place.
    let aside = staging.path().join("previous");
    if target.exists() {
        fs::rename(&target, &aside).map_err(fail(&target))?;
    }
    if let Err(error) = fs::rename(&built, &target) {
        let _ = fs::rename(&aside, &target);
        return Err(fail(&target)(error));
    }
    let path = runtime.join(RECORD);
    let partial = path.with_extension("json.partial");
    fs::write(&partial, text).map_err(fail(&partial))?;
    fs::rename(&partial, &path).map_err(fail(&path))?;
    Ok(record)
}

/// Removes the installed release: its record first, so that nothing launches a half-removed
/// build, then its folder. Returns the release removed. A build of the user's own stays.
pub fn remove(data_dir: &Path) -> Result<Option<String>, String> {
    let Some(current) = installed(data_dir)? else {
        return Ok(None);
    };
    let record = cursus_runtime::runtime_dir(data_dir).join(RECORD);
    fs::remove_file(&record).map_err(|error| format!("{}: {error}", record.display()))?;
    let dir = build_dir(data_dir, &current.tag);
    fs::remove_dir_all(&dir)
        .map_err(|error| format!("{} could not be removed: {error}", dir.display()))?;
    Ok(Some(current.tag))
}

/// The plain files under `dir`, as `/`-separated paths; a link or anything else is refused.
fn list(dir: &Path) -> std::io::Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((folder, prefix)) = pending.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push((entry.path(), format!("{name}/")));
            } else if kind.is_file() {
                found.insert(name);
            } else {
                return Err(std::io::Error::other(format!("{name} is not a plain file")));
            }
        }
    }
    Ok(found)
}

/// Checks the installed release before a launch, holding every file of it open
/// ([`Verified`]). `None` when no release is installed.
pub fn verify(data_dir: &Path) -> Result<Option<Verified>, String> {
    verify_with(data_dir, &pin_file().revoked)
}

fn verify_with(data_dir: &Path, withdrawn: &[String]) -> Result<Option<Verified>, String> {
    let Some(current) = installed(data_dir)? else {
        return Ok(None);
    };
    if withdrawn.contains(&current.tag) {
        return Err(revoked(&current.tag));
    }
    let dir = build_dir(data_dir, &current.tag);
    let changed = |what: &str| {
        format!(
            "the installed cursus-server in {} {what}; it is not run. Install it again with \
             `{RUNTIME_COMMAND} install`",
            dir.display()
        )
    };
    let found = list(&dir).map_err(|error| changed(&format!("cannot be read ({error})")))?;
    let recorded: BTreeSet<_> = current
        .files
        .iter()
        .map(|(path, ..)| path.clone())
        .collect();
    if found != recorded {
        return Err(changed("has an added or missing file"));
    }
    let mut server = None;
    let mut others = Vec::new();
    for (path, sha256, _) in &current.files {
        let file = dir.join(path);
        let mut held: File = open_held(&file)
            .map_err(|error| changed(&format!("has an unreadable {path} ({error})")))?;
        let (size, actual) = hash(&mut held)
            .map_err(|error| changed(&format!("has an unreadable {path} ({error})")))?;
        if actual != *sha256 {
            return Err(changed(&format!("has a changed {path}")));
        }
        if path == cursus_runtime::exe_name() {
            server = Some((held, actual, size));
        } else {
            others.push(held);
        }
    }
    let (held, sha256, size) = server.ok_or_else(|| changed("has no server"))?;
    Ok(Some(Verified {
        program: dir.join(cursus_runtime::exe_name()),
        approval: Approval {
            source: dir.clone(),
            sha256,
            size,
            approved_at: current.installed_at,
            version: Some(current.tag),
            cuda: current.cuda,
            caller: current.caller,
        },
        dir,
        held,
        others,
    }))
}

#[cfg(test)]
mod tests;
