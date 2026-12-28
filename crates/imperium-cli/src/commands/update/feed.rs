//! The release feed: GitHub Releases, each with a signed CLI manifest `cli.json`
//! (`{"version", "platforms": {"<platform>": {"url", "signature"}}}`).

use std::collections::BTreeMap;

use anyhow::{Context, bail};
use semver::Version;
use serde::Deserialize;

use super::{Channel, verify};

const RELEASES: &str =
    "https://api.github.com/repos/Densetsu152637/Imperium-App/releases?per_page=100";
const MANIFEST: &str = "cli.json";
/// The most bytes read of the release list or of a manifest.
const TEXT_LIMIT: usize = 16 * 1024 * 1024;
/// The most bytes read of a CLI archive.
const ARCHIVE_LIMIT: usize = 1024 * 1024 * 1024;

/// Where the feed is read from: GitHub, or a test's own.
pub(super) trait Source {
    /// The body at `url`, refused above `limit` bytes.
    async fn get(&self, url: &str, limit: usize) -> anyhow::Result<Vec<u8>>;
}

pub(super) struct GitHub;

impl Source for GitHub {
    async fn get(&self, url: &str, limit: usize) -> anyhow::Result<Vec<u8>> {
        if !url.starts_with("https://") {
            bail!("refusing a download that is not over https: {url}");
        }
        let client = reqwest::Client::builder()
            .user_agent("imperium")
            .https_only(true)
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()?;
        let mut response = client.get(url).send().await?.error_for_status()?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > limit {
                bail!("{url} is larger than {limit} bytes");
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

#[derive(Deserialize)]
struct Listed {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    platforms: BTreeMap<String, Download>,
}

#[derive(Debug, Deserialize)]
struct Download {
    url: String,
    #[serde(default)]
    signature: String,
}

/// A channel's newest release for this platform.
#[derive(Debug)]
pub(super) struct Release {
    pub(super) version: Version,
    platform: String,
    download: Download,
}

impl Release {
    /// The one folder the archive's entries are under.
    pub(super) fn folder(&self) -> String {
        format!("imperium-{}", self.platform)
    }
}

/// The release archives' platform names this computer can run, the best first.
fn platforms() -> &'static [&'static str] {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => &["linux-x64"],
        ("linux", "aarch64") => &["linux-arm64"],
        ("windows", "x86_64") => &["windows-x64"],
        ("windows", "aarch64") => &["windows-arm64"],
        ("macos", "x86_64") => &["macos-universal"],
        ("macos", "aarch64") => &["macos-arm64", "macos-universal"],
        _ => &[],
    }
}

/// The version a release's tag names, when the release belongs to `channel`.
fn version_on(channel: Channel, release: &Listed) -> Option<Version> {
    let version = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
    let belongs = match channel {
        Channel::Stable => !release.prerelease && version.pre.is_empty(),
        Channel::Experimental => version.pre.as_str() == "experimental",
    };
    (belongs && !release.draft).then_some(version)
}

/// The newest release of `channel` whose manifest has an archive for this platform.
pub(super) async fn latest(source: &impl Source, channel: Channel) -> anyhow::Result<Release> {
    let list: Vec<Listed> = serde_json::from_slice(&source.get(RELEASES, TEXT_LIMIT).await?)
        .context("the release list could not be read")?;
    let mut releases: Vec<(Version, Listed)> = list
        .into_iter()
        .filter_map(|release| Some((version_on(channel, &release)?, release)))
        .collect();
    releases.sort_by(|a, b| b.0.cmp(&a.0));
    for (version, release) in releases {
        let Some(asset) = release.assets.iter().find(|a| a.name == MANIFEST) else {
            continue;
        };
        let manifest: Manifest =
            serde_json::from_slice(&source.get(&asset.browser_download_url, TEXT_LIMIT).await?)
                .context("the CLI manifest could not be read")?;
        if manifest.version != version.to_string() {
            bail!(
                "the CLI manifest of v{version} names version {}; nothing is installed",
                manifest.version
            );
        }
        let mut entries = manifest.platforms;
        if let Some((platform, download)) = platforms()
            .iter()
            .find_map(|name| Some(((*name).to_string(), entries.remove(*name)?)))
        {
            return Ok(Release {
                version,
                platform,
                download,
            });
        }
    }
    bail!("no release on this channel has a signed CLI archive for this computer")
}

/// Downloads the release's archive and returns it only when its signature holds.
pub(super) async fn download(
    source: &impl Source,
    release: &Release,
    public_key: &str,
) -> anyhow::Result<Vec<u8>> {
    if release.download.signature.trim().is_empty() {
        bail!("the download is not signed; nothing is installed");
    }
    let bytes = source.get(&release.download.url, ARCHIVE_LIMIT).await?;
    verify::signature(&bytes, &release.download.signature, public_key)
        .context("nothing is installed")?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::update::verify::fixture;

    struct Stub(BTreeMap<String, Vec<u8>>);

    impl Source for Stub {
        async fn get(&self, url: &str, _limit: usize) -> anyhow::Result<Vec<u8>> {
            self.0.get(url).cloned().context("not in the stub")
        }
    }

    fn stub(signature: &str, archive: &[u8]) -> Stub {
        let release = |tag: &str, prerelease: bool| {
            serde_json::json!({"tag_name": tag, "prerelease": prerelease, "assets": [
                {"name": MANIFEST, "browser_download_url": format!("https://x/{tag}.json")}]})
        };
        let manifest = |version: &str| {
            let platforms: BTreeMap<&str, serde_json::Value> = platforms()
                .iter()
                .map(|name| {
                    (
                        *name,
                        serde_json::json!({"url": "https://x/a", "signature": signature}),
                    )
                })
                .collect();
            serde_json::to_vec(&serde_json::json!({"version": version, "platforms": platforms}))
                .unwrap()
        };
        let list = serde_json::json!([
            release("v1.2.0", false),
            release("v1.3.5-experimental", true),
            release("v1.1.0", false),
        ]);
        Stub(BTreeMap::from([
            (RELEASES.to_string(), serde_json::to_vec(&list).unwrap()),
            ("https://x/v1.2.0.json".to_string(), manifest("1.2.0")),
            (
                "https://x/v1.3.5-experimental.json".to_string(),
                manifest("1.3.5-experimental"),
            ),
            ("https://x/a".to_string(), archive.to_vec()),
        ]))
    }

    fn block<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn each_channel_takes_its_own_newest_release() {
        let feed = stub(fixture::SIGNATURE, fixture::DATA);
        for (channel, want) in [
            (Channel::Stable, "1.2.0"),
            (Channel::Experimental, "1.3.5-experimental"),
        ] {
            let release = block(latest(&feed, channel)).unwrap();
            assert_eq!(release.version.to_string(), want);
        }
    }

    #[test]
    fn a_signed_archive_is_taken_and_a_tampered_or_unsigned_one_refused() {
        let get = |signature: &str, data: &[u8]| {
            let feed = stub(signature, data);
            block(async {
                let release = latest(&feed, Channel::Stable).await?;
                download(&feed, &release, fixture::PUBLIC_KEY).await
            })
        };
        assert_eq!(
            get(fixture::SIGNATURE, fixture::DATA).unwrap(),
            fixture::DATA
        );
        assert!(get(fixture::SIGNATURE, b"tampered").is_err());
        assert!(get("", fixture::DATA).is_err());
    }
}
