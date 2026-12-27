//! The managed `whisper-server`: a release of github.com/ggml-org/whisper.cpp installed per user
//! under the data folder, in one folder per release.
//!
//! An archive is downloaded only from the official asset address, checked against the release's
//! SHA-256 digest while it arrives, unpacked (entries that would land outside are refused) and
//! only then recorded as the one in use. A failure at any step leaves the earlier install alone:
//! a running `whisper-server.exe` is never overwritten.
//!
//! Upstream publishes its binaries on build tags (`b5907`); its semver tags (`v1.9.6`) carry no
//! assets, so an update takes the newest release that has this platform's file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::runtime::{
    Asset, GITHUB_API, InstallError, Release, download, expected_sha256, extract, github,
    parse_tag, safe_file_name,
};

/// Where releases come from.
pub const SOURCE: &str = "github.com/ggml-org/whisper.cpp";
const REPOSITORY: &str = "ggml-org/whisper.cpp";
/// The release `install` takes. `update` moves past it.
pub const PINNED_TAG: &str = "b5907";

/// The asset for this platform, or why there is none. `cuda`: an NVIDIA GPU is present.
pub fn asset_name(os: &str, arch: &str, cuda: bool) -> Result<&'static str, String> {
    Ok(match (os, arch) {
        ("windows", "x86_64") if cuda => "whisper-bin-win-cuda-12.4.0-x64.zip",
        ("windows", "x86_64") => "whisper-bin-x64.zip",
        ("windows", "aarch64") => "whisper-bin-win-cpu-arm64.zip",
        ("linux", "x86_64") => "whisper-bin-ubuntu-x64.tar.gz",
        ("linux", "aarch64") => "whisper-bin-ubuntu-arm64.tar.gz",
        _ => {
            return Err(format!(
                "whisper.cpp publishes no whisper-server for {os} {arch}: install it yourself \
                 (on PATH, or set voice.local.binary)"
            ));
        }
    })
}

/// The install in use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub tag: String,
    /// The `whisper-server` executable, relative to the runtime's folder.
    pub binary: PathBuf,
    /// Built with CUDA; a build without it runs on the CPU only.
    pub cuda: bool,
}

/// `<data>/runtimes/whisper.cpp`.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("runtimes").join("whisper.cpp")
}

/// The recorded install, when its executable is still there.
pub fn installed(data_dir: &Path) -> Option<Installed> {
    let text = std::fs::read(root(data_dir).join("current.json")).ok()?;
    let installed: Installed = serde_json::from_slice(&text).ok()?;
    let plain = installed
        .binary
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)));
    (plain && root(data_dir).join(&installed.binary).is_file()).then_some(installed)
}

/// What would be downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub tag: String,
    pub asset: Asset,
    pub cuda: bool,
}

/// Whether `asset` sits at an official address of whisper.cpp under `api`.
fn check_origin(api: &str, asset: &Asset) -> Result<(), InstallError> {
    let prefix = format!(
        "{}/repos/{REPOSITORY}/releases/assets/",
        api.trim_end_matches('/')
    );
    let id = asset.url.strip_prefix(&prefix).unwrap_or_default();
    if !safe_file_name(&asset.name) || id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(InstallError::Download(
            asset.name.clone(),
            format!("{} is not an official whisper.cpp release asset", asset.url),
        ));
    }
    Ok(())
}

/// The offer in `releases` (newest first): the pinned release, or with `latest` the newest one
/// that carries this platform's file.
pub fn pick(releases: &[Release], name: &str, latest: bool) -> Option<Offer> {
    releases
        .iter()
        .filter(|release| parse_tag(&release.tag_name).is_some())
        .filter(|release| latest || release.tag_name == PINNED_TAG)
        .find_map(|release| {
            let asset = release.assets.iter().find(|asset| asset.name == name)?;
            Some(Offer {
                tag: release.tag_name.clone(),
                asset: asset.clone(),
                cuda: name.contains("cuda"),
            })
        })
}

/// Reads the offer from `api` (normally [`GITHUB_API`]); nothing of the asset is fetched.
pub async fn offer(
    http: &reqwest::Client,
    api: &str,
    name: &str,
    latest: bool,
) -> Result<Offer, InstallError> {
    let api = if api.is_empty() { GITHUB_API } else { api };
    let base = format!("{}/repos/{REPOSITORY}/releases", api.trim_end_matches('/'));
    let url = if latest {
        format!("{base}?per_page=20")
    } else {
        format!("{base}/tags/{PINNED_TAG}")
    };
    let fail = |error: String| InstallError::Release(PINNED_TAG.to_string(), error);
    let request = http
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "imperium");
    let bytes = github::send(request)
        .await
        .map_err(fail)?
        .bytes()
        .await
        .map_err(|error| fail(error.to_string()))?;
    let releases: Vec<Release> = if latest {
        serde_json::from_slice(&bytes).map_err(|error| fail(error.to_string()))?
    } else {
        vec![serde_json::from_slice(&bytes).map_err(|error| fail(error.to_string()))?]
    };
    let offer =
        pick(&releases, name, latest).ok_or_else(|| fail(format!("no release has {name}")))?;
    check_origin(api, &offer.asset)?;
    expected_sha256(&offer.asset)?;
    Ok(offer)
}

/// Downloads and unpacks `offer`, then records it as the install in use.
pub async fn install(
    http: &reqwest::Client,
    api: &str,
    data_dir: &Path,
    offer: &Offer,
) -> Result<Installed, InstallError> {
    let api = if api.is_empty() { GITHUB_API } else { api };
    check_origin(api, &offer.asset)?;
    let fail =
        |error: std::io::Error| InstallError::Download(offer.asset.name.clone(), error.to_string());
    let root = root(data_dir);
    // The folder name holds the digest, so a re-published asset never lands on a running one.
    let digest = hex(&Sha256::digest(expected_sha256(&offer.asset)?.as_bytes()));
    let folder = format!("{}-{}", offer.tag, &digest[..8]);
    let target = root.join(&folder);
    std::fs::create_dir_all(&root).map_err(fail)?;
    let staging = root.join(format!(".staging-{}-{}", std::process::id(), folder));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(fail)?;
    let result = async {
        let archive = staging.join(&offer.asset.name);
        download(http, &offer.asset, &archive, &|_| {}, 0).await?;
        let unpacked = staging.join("files");
        extract(&archive, &unpacked)?;
        let server = find_server(&unpacked, 4).ok_or_else(|| {
            InstallError::Download(
                offer.asset.name.clone(),
                "the archive has no whisper-server".into(),
            )
        })?;
        let inside = server
            .strip_prefix(&unpacked)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        if !target.join(&inside).is_file() {
            let _ = std::fs::remove_dir_all(&target);
            std::fs::rename(&unpacked, &target).map_err(fail)?;
        }
        let installed = Installed {
            tag: offer.tag.clone(),
            binary: Path::new(&folder).join(inside),
            cuda: offer.cuda,
        };
        let marker = staging.join("current.json");
        let text = serde_json::to_vec(&installed).map_err(|error| fail(error.into()))?;
        std::fs::write(&marker, text).map_err(fail)?;
        std::fs::rename(&marker, root.join("current.json")).map_err(fail)?;
        Ok(installed)
    }
    .await;
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn find_server(dir: &Path, depth: usize) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "whisper-server.exe"
    } else {
        "whisper-server"
    };
    let here = dir.join(name);
    if here.is_file() {
        return Some(here);
    }
    if depth == 0 {
        return None;
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .find_map(|entry| find_server(&entry.path(), depth - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, names: &[&str]) -> Release {
        Release {
            tag_name: tag.into(),
            assets: names
                .iter()
                .map(|name| Asset {
                    name: (*name).into(),
                    url: format!("{GITHUB_API}/repos/{REPOSITORY}/releases/assets/1"),
                    size: 1,
                    digest: Some(format!("sha256:{}", "a".repeat(64))),
                })
                .collect(),
            api: String::new(),
        }
    }

    #[test]
    fn a_platform_without_an_asset_says_so_and_names_the_path_route() {
        let why = asset_name("macos", "aarch64", false).unwrap_err();
        assert!(why.contains("PATH"), "{why}");
        assert_eq!(
            asset_name("linux", "x86_64", true).unwrap(),
            "whisper-bin-ubuntu-x64.tar.gz"
        );
    }

    #[test]
    fn install_takes_the_pinned_release_and_update_the_newest_with_the_file() {
        let name = "whisper-bin-x64.zip";
        let releases = [
            release("v1.9.9", &[]),
            release("b6000", &[name]),
            release(PINNED_TAG, &[name]),
        ];
        assert_eq!(pick(&releases, name, false).unwrap().tag, PINNED_TAG);
        assert_eq!(pick(&releases, name, true).unwrap().tag, "b6000");
    }

    #[test]
    fn an_asset_elsewhere_is_refused() {
        let mut asset = release(PINNED_TAG, &["whisper-bin-x64.zip"])
            .assets
            .remove(0);
        check_origin(GITHUB_API, &asset).unwrap();
        asset.url = "https://example.com/whisper.zip".into();
        assert!(check_origin(GITHUB_API, &asset).is_err());
    }

    #[tokio::test]
    async fn a_wrong_hash_leaves_the_old_install_in_place() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root(data.path()).join("old")).unwrap();
        std::fs::write(root(data.path()).join("old/whisper-server"), "x").unwrap();
        let old = Installed {
            tag: "b1".into(),
            binary: "old/whisper-server".into(),
            cuda: false,
        };
        std::fs::write(
            root(data.path()).join("current.json"),
            serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();
        let app = axum::Router::new().fallback(|| async { "not the published bytes" });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let mut offer = pick(
            &[release(PINNED_TAG, &["whisper-bin-x64.zip"])],
            "whisper-bin-x64.zip",
            false,
        )
        .unwrap();
        offer.asset.url = format!("{api}/repos/{REPOSITORY}/releases/assets/1");
        let error = install(&reqwest::Client::new(), &api, data.path(), &offer)
            .await
            .unwrap_err();
        assert!(matches!(error, InstallError::Checksum { .. }), "{error}");
        assert_eq!(installed(data.path()), Some(old));
    }
}
