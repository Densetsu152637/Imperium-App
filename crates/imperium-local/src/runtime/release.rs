use super::*;

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("could not read llama.cpp release {0}: {1}")]
    Release(String, String),
    #[error("download of {0} failed: {1}")]
    Download(String, String),
    #[error("llama.cpp {release} has no build for {wanted}")]
    NoBuild { release: String, wanted: String },
    #[error("the release lists no SHA-256 digest for {0}, so it cannot be verified")]
    NoDigest(String),
    #[error("checksum mismatch for {file}: expected {expected}, got {actual}")]
    Checksum {
        file: String,
        expected: String,
        actual: String,
    },
    #[error(
        "llama.cpp's latest release is {found}, not the {approved} you approved: look at what it \
         downloads again before approving"
    )]
    Changed { approved: String, found: String },
    #[error("{0} does not contain llama-server")]
    MissingServer(String),
    #[error("no llama.cpp build works on this machine: {0}")]
    NothingWorks(String),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

pub(crate) fn io(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> InstallError {
    let context = context.into();
    move |error| InstallError::Io(context, error)
}

/// A GitHub release, as the REST API lists it.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Release {
    #[serde(default)]
    pub tag_name: String,
    pub assets: Vec<Asset>,
    /// The API this release was read from (empty: [`GITHUB_API`]); never read from or written
    /// to JSON. Assets are downloaded only from official addresses under it ([`check_origin`]).
    #[serde(skip)]
    pub api: String,
}

/// A release asset.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Asset {
    pub name: String,
    /// The API URL, which serves the file to `Accept: application/octet-stream` (the
    /// `github.com/.../releases/download` links have returned 504 for hours at a time).
    pub url: String,
    #[serde(default)]
    pub size: u64,
    /// Such as `sha256:3c53...`.
    #[serde(default)]
    pub digest: Option<String>,
}

/// The assets a build is installed from: llama.cpp's archive, then any companions it needs
/// (the CUDA runtime libraries llama.cpp ships separately for its CUDA builds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub pack: String,
    /// The release the assets belong to, such as `b12900`.
    pub release: String,
    /// The API the release was read from (empty: [`GITHUB_API`]).
    pub api: String,
    pub assets: Vec<Asset>,
}

impl Selection {
    pub fn total_bytes(&self) -> u64 {
        self.assets.iter().map(|asset| asset.size).sum()
    }
}

/// A release asset's name read as `<llama|cudart>-...-bin-<os>[-<variant>...]-<arch>.<ext>`,
/// such as `llama-b12180-bin-win-cuda-13.5-x64.zip`.
pub(super) struct AssetName<'a> {
    cudart: bool,
    os: &'a str,
    variant: Vec<&'a str>,
    arch: &'a str,
    /// Everything after `-bin-`, which a CUDA build and its runtime libraries share.
    key: &'a str,
}

pub(super) fn parse_asset(name: &str) -> Option<AssetName<'_>> {
    let stem = name
        .strip_suffix(".zip")
        .or_else(|| name.strip_suffix(".tar.gz"))?;
    let (prefix, key) = stem.split_once("-bin-")?;
    let cudart = prefix.starts_with("cudart-");
    if !cudart && !prefix.starts_with("llama-") {
        return None;
    }
    let tokens: Vec<&str> = key.split('-').collect();
    let (os, rest) = tokens.split_first()?;
    let (arch, variant) = rest.split_last()?;
    Some(AssetName {
        cudart,
        os,
        variant: variant.to_vec(),
        arch,
        key,
    })
}

pub(super) fn os_matches(token: &str, os: &str) -> bool {
    match os {
        "windows" => token == "win",
        "linux" => token == "ubuntu" || token == "linux",
        "macos" => token == "macos",
        _ => false,
    }
}

pub(super) fn backend_matches(os: &str, arch: &str, variant: &[&str], backend: &str) -> bool {
    match (backend, variant) {
        ("cpu", [] | ["cpu"]) | ("vulkan", ["vulkan"]) | ("rocm", ["rocm", _]) => true,
        ("metal", []) => os == "macos" && arch == "arm64",
        ("cuda12", ["cuda", version]) => version.starts_with("12."),
        ("cuda13", ["cuda", version]) => version.starts_with("13."),
        _ => false,
    }
}

/// The assets of `release` that install `pack` (`<os>-<arch>-<backend>`), or `None` when the
/// release has no such build.
pub fn select(release: &Release, pack: &str) -> Option<Selection> {
    let mut parts = pack.splitn(3, '-');
    let (os, arch, backend) = (parts.next()?, parts.next()?, parts.next()?);
    let main = release.assets.iter().find(|asset| {
        parse_asset(&asset.name).is_some_and(|name| {
            !name.cudart
                && os_matches(name.os, os)
                && name.arch == arch
                && backend_matches(os, arch, &name.variant, backend)
        })
    })?;
    let key = parse_asset(&main.name)?.key;
    let mut assets = vec![main.clone()];
    assets.extend(
        release
            .assets
            .iter()
            .filter(|asset| {
                parse_asset(&asset.name).is_some_and(|name| name.cudart && name.key == key)
            })
            .cloned(),
    );
    Some(Selection {
        pack: pack.to_string(),
        release: if release.tag_name.is_empty() {
            llama_cpp_ref().to_string()
        } else {
            release.tag_name.clone()
        },
        api: release.api.clone(),
        assets,
    })
}

/// The SHA-256 an asset must have, from its `digest`.
pub fn expected_sha256(asset: &Asset) -> Result<String, InstallError> {
    asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase)
        .filter(|hex| hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| InstallError::NoDigest(asset.name.clone()))
}

/// GETs the release at `path` under `api` (`label` names it in an error).
async fn read_release(
    http: &reqwest::Client,
    api: &str,
    path: &str,
    label: &str,
) -> Result<Release, InstallError> {
    let url = format!(
        "{}/repos/{LLAMA_CPP_REPOSITORY}/releases/{path}",
        api.trim_end_matches('/')
    );
    let fail = |error: String| InstallError::Release(label.to_string(), error);
    let request = http
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", USER_AGENT);
    let response = github::send(request).await.map_err(fail)?;
    let bytes = response
        .bytes()
        .await
        .map_err(|error| fail(error.to_string()))?;
    let mut release: Release =
        serde_json::from_slice(&bytes).map_err(|error| fail(error.to_string()))?;
    release.api = api.to_string();
    if !valid_tag(&release.tag_name) {
        return Err(fail(format!(
            "the release is named {:?}, not a build such as b12180 or a version such as v1.2.0",
            release.tag_name
        )));
    }
    Ok(release)
}

/// The release that carries the binaries of `release`: itself for a build tag (`b12900`); for
/// a semver release (`v1.2.0`), which publishes none, the build its assets or its
/// [`MARKER_ASSET`] name, read as its own release.
async fn with_binaries(
    http: &reqwest::Client,
    api: &str,
    release: Release,
) -> Result<Release, InstallError> {
    if valid_ref(&release.tag_name) {
        return Ok(release);
    }
    let tag = release.tag_name.clone();
    let fail = |why: String| InstallError::Release(tag.clone(), why);
    let build = match assets_build(&release.assets) {
        Some(build) => build,
        None => {
            let marker = release
                .assets
                .iter()
                .find(|asset| asset.name == MARKER_ASSET)
                .ok_or_else(|| fail(format!("it names no llama.cpp build ({MARKER_ASSET})")))?;
            marker_build(&read_marker(http, api, marker).await?)
                .ok_or_else(|| fail(format!("its {MARKER_ASSET} names no build such as b12900")))?
        }
    };
    let name = format!("b{build}");
    let built = read_release(http, api, &format!("tags/{name}"), &name).await?;
    if built.tag_name != name {
        return Err(fail(format!(
            "its build is {name}, but {} was read",
            built.tag_name
        )));
    }
    Ok(built)
}

/// The small text asset `marker` (at an official address, and as its digest says).
async fn read_marker(
    http: &reqwest::Client,
    api: &str,
    marker: &Asset,
) -> Result<String, InstallError> {
    const LIMIT: u64 = 64;
    check_origin(api, marker)?;
    let expected = expected_sha256(marker)?;
    let fail = |error: String| InstallError::Download(marker.name.clone(), error);
    if marker.size > LIMIT {
        return Err(fail(format!(
            "{} bytes is too large for a build tag",
            marker.size
        )));
    }
    let request = http
        .get(&marker.url)
        .header("Accept", "application/octet-stream")
        .header("User-Agent", USER_AGENT);
    let bytes = github::send(request)
        .await
        .map_err(fail)?
        .bytes()
        .await
        .map_err(|error| fail(error.to_string()))?;
    let actual = hex(&Sha256::digest(&bytes));
    if bytes.len() as u64 > LIMIT || actual != expected {
        return Err(InstallError::Checksum {
            file: marker.name.clone(),
            expected,
            actual,
        });
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads the release `tag` (`b12900` or `v1.2.0`) from `api` (normally [`GITHUB_API`]); a
/// semver release is read as the build it names ([`with_binaries`]), so the result's tag is
/// always a build tag.
pub async fn fetch_release(
    http: &reqwest::Client,
    api: &str,
    tag: &str,
) -> Result<Release, InstallError> {
    if !valid_tag(tag) {
        return Err(InstallError::Release(
            tag.to_string(),
            "name a release such as b12900 or v1.2.0".into(),
        ));
    }
    let release = read_release(http, api, &format!("tags/{tag}"), tag).await?;
    with_binaries(http, api, release).await
}

/// A release asset's name as one plain file name: letters, digits and `.`, `-`, `_`, `+`, no
/// separators, and not `.` or `..`.
pub fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+'))
}

/// The address of release asset `id` under the API at `api`: where llama.cpp's own repository
/// serves it, and the only place an asset is downloaded from.
pub fn official_asset_prefix(api: &str) -> String {
    format!(
        "{}/repos/{LLAMA_CPP_REPOSITORY}/releases/assets/",
        api.trim_end_matches('/')
    )
}

/// Reads llama.cpp's latest release from `api` (normally [`GITHUB_API`]), as the build it
/// publishes ([`fetch_release`]); refuses one named neither `b<digits>` nor `v<x>.<y>.<z>`.
pub async fn fetch_latest(http: &reqwest::Client, api: &str) -> Result<Release, InstallError> {
    let release = read_release(http, api, "latest", "latest").await?;
    with_binaries(http, api, release).await
}

/// Whether `asset` may be downloaded: a plain file name at an official address, which is
/// `<api>/repos/ggml-org/llama.cpp/releases/assets/<id>` (`api` empty: [`GITHUB_API`]). Checked
/// again for every asset just before it is fetched, whatever planned the install.
pub fn check_origin(api: &str, asset: &Asset) -> Result<(), InstallError> {
    let api = if api.is_empty() { GITHUB_API } else { api };
    let id = asset
        .url
        .strip_prefix(&official_asset_prefix(api))
        .unwrap_or_default();
    if !safe_file_name(&asset.name)
        || id.is_empty()
        || !id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(InstallError::Download(
            asset.name.clone(),
            format!("{} is not an official llama.cpp release asset", asset.url),
        ));
    }
    Ok(())
}

/// The release the user approved, `approved` (a tag such as `b12900`), read again: the latest
/// when that is what was approved, the pinned release when that was. When the latest has moved
/// on since the user was shown the other one, nothing is installed ([`InstallError::Changed`]).
pub async fn fetch_approved(
    http: &reqwest::Client,
    api: &str,
    approved: &str,
) -> Result<Release, InstallError> {
    if !valid_ref(approved) {
        return Err(InstallError::Release(
            approved.to_string(),
            "name the release you approved, such as b12900".into(),
        ));
    }
    let release = if approved == llama_cpp_ref() {
        fetch_release(http, api, approved).await?
    } else {
        fetch_latest(http, api).await?
    };
    if release.tag_name != approved {
        return Err(InstallError::Changed {
            approved: approved.to_string(),
            found: release.tag_name,
        });
    }
    Ok(release)
}

/// The release the user chose by tag (`imperium runtime update --tag`), `approved` being the
/// build tag the CLI showed (a semver tag resolves to it): read again, exactly that build.
pub async fn fetch_exact(
    http: &reqwest::Client,
    api: &str,
    approved: &str,
) -> Result<Release, InstallError> {
    if !valid_ref(approved) {
        return Err(InstallError::Release(
            approved.to_string(),
            "name the build you approved, such as b12900".into(),
        ));
    }
    let release = fetch_release(http, api, approved).await?;
    if release.tag_name != approved {
        return Err(InstallError::Changed {
            approved: approved.to_string(),
            found: release.tag_name,
        });
    }
    Ok(release)
}
