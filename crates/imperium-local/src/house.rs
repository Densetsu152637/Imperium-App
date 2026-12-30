//! The one deployment model Imperium offers: its approved packages, the one that fits this
//! computer, what it needs, and whether the files on disk are that package.
//!
//! The packages are data (`house_models.json`), and there is none yet: nothing is offered,
//! nothing is downloaded, and nothing loads from the package folder. A package without an `https`
//! address and a SHA-256 for every file is not offered at all. Files are kept only when they hash
//! to a package, and hashed again before each load.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use imperium_api::encoding::hex;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, RANGE};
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

    /// Whether every file is in `dir` with its size. No hash is read: [`check_launch`] does that
    /// before a load.
    pub fn present(&self, dir: &Path) -> bool {
        self.files.iter().all(|file| {
            fs::metadata(dir.join(&file.name))
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size)
        })
    }

    /// Bytes of its files already in `dir`, finished or partly downloaded.
    pub fn done_bytes(&self, dir: &Path) -> u64 {
        self.files
            .iter()
            .map(|file| match fs::metadata(part_path(dir, file)) {
                Ok(part) => part.len().min(file.size),
                Err(_) => fs::metadata(dir.join(&file.name))
                    .ok()
                    .filter(|meta| meta.len() == file.size)
                    .map_or(0, |meta| meta.len()),
            })
            .sum()
    }
}

/// The package offered on this computer, and why that one.
#[derive(Debug, Clone)]
pub struct Choice<'a> {
    pub package: &'a Package,
    /// What this computer or its settings lack for it; empty when it fits.
    pub unmet: Vec<String>,
    /// One sentence.
    pub reason: &'static str,
}

const INSTALLED_REASON: &str = "It is the version already downloaded on this computer.";
const LARGEST_REASON: &str =
    "It is the largest version that this computer's memory, runtime and settings can run.";
const UNFIT_REASON: &str =
    "No version fits this computer yet; this is the smallest, and what it lacks is listed.";

impl Catalogue {
    /// A catalogue that cannot be read offers nothing.
    pub fn parse(text: &str) -> Catalogue {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// The packages approved as [`ALIAS`] that have a source.
    fn offers(&self) -> impl DoubleEndedIterator<Item = &Package> {
        self.packages
            .iter()
            .filter(|package| package.alias == ALIAS && package.sourced())
    }

    /// The first approved package, if any.
    pub fn approved(&self) -> Option<&Package> {
        self.offers().next()
    }

    /// The package whose files are in `dir`. Where the sizes cannot tell two apart, the hashes do.
    fn installed(&self, dir: &Path) -> Option<&Package> {
        let there: Vec<&Package> = self
            .offers()
            .filter(|package| package.present(dir))
            .collect();
        match there.as_slice() {
            [] => None,
            [only] => Some(*only),
            several => several
                .iter()
                .find(|package| verify(package, dir).is_ok())
                .or(several.first())
                .copied(),
        }
    }

    /// The package to offer: the one installed in `dir`, else the largest this computer meets the
    /// needs of, else the smallest with what is missing. `hardware` is `None` while local models
    /// are off. Nothing is read from the network and nothing is changed.
    pub fn choose(
        &self,
        dir: &Path,
        hardware: Option<&Hardware>,
        runtime: Option<&str>,
        context: Option<u32>,
    ) -> Option<Choice<'_>> {
        let lacks = |package: &Package| match hardware {
            Some(hardware) => unmet(package, hardware, runtime, context),
            None => vec!["Local models are off.".to_string()],
        };
        // Reversed, so that of two equally large ones the first listed wins.
        let largest = || {
            self.offers()
                .rev()
                .filter(|package| lacks(package).is_empty())
                .max_by_key(|package| package.size_bytes())
        };
        let smallest = || self.offers().min_by_key(|package| package.size_bytes());
        let (package, reason) = self
            .installed(dir)
            .map(|package| (package, INSTALLED_REASON))
            .or_else(|| largest().map(|package| (package, LARGEST_REASON)))
            .or_else(|| smallest().map(|package| (package, UNFIT_REASON)))?;
        Some(Choice {
            package,
            unmet: lacks(package),
            reason,
        })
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

/// The check before a [`governed`] model loads: the file belongs to an approved package, every
/// file of that package is as approved, and it runs on this launch. `runtime` is the version of
/// the `cursus-server` about to run it, `context` the tokens per call it is launched with.
pub fn check_launch(
    catalogue: &Catalogue,
    model_path: &Path,
    runtime: Option<&str>,
    context: u32,
) -> Result<(), String> {
    if catalogue.approved().is_none() {
        return Err(format!(
            "no approved package provides {ALIAS}; choose another model"
        ));
    }
    let dir = model_path.parent().unwrap_or(Path::new("."));
    let mut owners: Vec<&Package> = catalogue
        .offers()
        .filter(|package| {
            package.files.iter().any(|file| {
                model_path
                    .file_name()
                    .is_some_and(|name| name == file.name.as_str())
            })
        })
        .collect();
    // The package whose files are there is the one a refusal speaks of.
    owners.sort_by_key(|package| !package.present(dir));
    let mut refusal = None;
    for package in owners {
        let checked = if runtime != Some(package.runtime.as_str()) {
            Err(format!(
                "{} needs cursus-server release {}: run `{RUNTIME_COMMAND} update`",
                package.name, package.runtime
            ))
        } else if context > package.context {
            Err(format!(
                "{} takes at most {} tokens per call",
                package.name, package.context
            ))
        } else {
            verify(package, dir)
        };
        match checked {
            Ok(()) => return Ok(()),
            Err(why) => {
                refusal.get_or_insert(why);
            }
        }
    }
    Err(refusal.unwrap_or_else(|| "this file is not part of an approved package".into()))
}

fn part_path(dir: &Path, file: &PackageFile) -> PathBuf {
    dir.join(format!("{}.part", file.name))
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

/// Downloads the files of `package` that are not already there and intact into `dir`. A download
/// broken off before is continued from its `.part` file.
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
        fetch(http, file, &part_path(dir, file), &target).await?;
    }
    Ok(())
}

/// Downloads `file` through `part` to `target`. The part is continued when the server answers the
/// `Range` request with that range and started over otherwise; whatever its origin it is hashed
/// whole before it is kept. A download that breaks off keeps the part.
async fn fetch(
    http: &reqwest::Client,
    file: &PackageFile,
    part: &Path,
    target: &Path,
) -> Result<(), String> {
    let fail = |error: String| format!("downloading {}: {error}", file.name);
    let mut have = fs::metadata(part).map_or(0, |meta| meta.len());
    // A full part is finished by its hash alone; a wrong or longer one starts over.
    if have == file.size && have > 0 && keep(file, part, target).is_ok() {
        return Ok(());
    }
    if have >= file.size {
        let _ = fs::remove_file(part);
        have = 0;
    }
    loop {
        let mut request = http.get(&file.url).header(
            "User-Agent",
            concat!("imperium/", env!("CARGO_PKG_VERSION")),
        );
        if have > 0 {
            request = request.header(RANGE, format!("bytes={have}-"));
        }
        let response = request
            .send()
            .await
            .map_err(|error| fail(error.without_url().to_string()))?;
        let status = response.status();
        let resumed = have > 0
            && status == StatusCode::PARTIAL_CONTENT
            && response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with(&format!("bytes {have}-")));
        // A range that cannot be served, or another one than asked for: ask for the whole file.
        if have > 0
            && !resumed
            && matches!(
                status,
                StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE
            )
        {
            let _ = fs::remove_file(part);
            have = 0;
            continue;
        }
        let response = response
            .error_for_status()
            .map_err(|error| fail(error.without_url().to_string()))?;
        if !resumed {
            have = 0;
        }
        let mut out = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(part)
            .map_err(|error| fail(error.to_string()))?;
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|error| fail(error.without_url().to_string()))?;
            have += chunk.len() as u64;
            if have > file.size {
                drop(out);
                let _ = fs::remove_file(part);
                return Err(fail("larger than the approved file; deleted".into()));
            }
            out.write_all(&chunk)
                .map_err(|error| fail(error.to_string()))?;
        }
        drop(out);
        if have < file.size {
            return Err(fail("the download ended early; it can be resumed".into()));
        }
        return keep(file, part, target);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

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

    const RUNTIME: &str = "v1";

    /// Three packages of 4, 8 and 16 bytes that need 4, 8 and 16 GiB; the largest also 8 GiB
    /// of GPU memory.
    fn three() -> Catalogue {
        let entry = |name: &str, size: usize, ram: u64, vram: u64| {
            let body = vec![b'x'; size];
            serde_json::json!({
                "alias": ALIAS, "name": name, "runtime": RUNTIME, "context": 1000,
                "min_ram_bytes": ram << 30, "min_vram_bytes": vram << 30,
                "files": [{"name": format!("{name}.bin"), "url": "https://example.invalid/w",
                           "sha256": hex(&Sha256::digest(&body)), "size": size}],
            })
        };
        Catalogue::parse(
            &serde_json::json!({"packages": [
                entry("small", 4, 4, 0), entry("large", 16, 16, 8), entry("middle", 8, 8, 0),
            ]})
            .to_string(),
        )
    }

    fn machine(ram: u64, vram: Option<u64>) -> Hardware {
        Hardware {
            gpus: vram
                .map(|vram| crate::hardware::Gpu {
                    name: "gpu".into(),
                    vendor: "nvidia".into(),
                    vram_total_bytes: vram << 30,
                    vram_free_bytes: vram << 30,
                    driver: None,
                })
                .into_iter()
                .collect(),
            ram_total_bytes: ram << 30,
            ram_available_bytes: ram << 30,
            cpu_cores: 8,
            unified_memory: false,
            overridden: false,
            vram_overridden: false,
        }
    }

    fn chosen(dir: &Path, hardware: &Hardware) -> (String, Vec<String>, &'static str) {
        let catalogue = three();
        let choice = catalogue
            .choose(dir, Some(hardware), Some(RUNTIME), None)
            .unwrap();
        (choice.package.name.clone(), choice.unmet, choice.reason)
    }

    #[test]
    fn the_largest_package_that_fits_is_offered_else_the_smallest_with_what_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        for (ram, vram, name) in [(32, 12, "large"), (12, 12, "middle"), (6, 0, "small")] {
            let (offered, unmet, reason) = chosen(dir.path(), &machine(ram, Some(vram)));
            assert_eq!(offered, name);
            assert!(unmet.is_empty(), "{unmet:?}");
            assert_eq!(reason, LARGEST_REASON);
        }
        let (offered, unmet, reason) = chosen(dir.path(), &machine(2, Some(12)));
        assert_eq!(offered, "small");
        assert!(unmet.iter().any(|line| line.contains("4 GiB of memory")));
        assert_eq!(reason, UNFIT_REASON);
    }

    #[test]
    fn runtime_and_context_needs_count_as_much_as_memory() {
        let dir = tempfile::tempdir().unwrap();
        let hardware = machine(64, Some(24));
        for (runtime, context) in [(None, None), (Some(RUNTIME), Some(2000))] {
            let catalogue = three();
            let choice = catalogue
                .choose(dir.path(), Some(&hardware), runtime, context)
                .unwrap();
            assert_eq!(choice.package.name, "small");
            assert!(!choice.unmet.is_empty());
            assert_eq!(choice.reason, UNFIT_REASON);
        }
    }

    #[test]
    fn unknown_gpu_memory_never_selects_a_package_that_needs_it() {
        let dir = tempfile::tempdir().unwrap();
        for gpu in [None, Some(0)] {
            assert_eq!(chosen(dir.path(), &machine(64, gpu)).0, "middle");
        }
    }

    #[test]
    fn an_installed_package_stays_the_one_offered() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("small.bin"), b"xxxx").unwrap();
        let (offered, _, reason) = chosen(dir.path(), &machine(64, Some(24)));
        assert_eq!(offered, "small");
        assert_eq!(reason, INSTALLED_REASON);
        check_launch(&three(), &dir.path().join("small.bin"), Some(RUNTIME), 10).unwrap();
        // Choosing wrote nothing.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        // A file that is not whole is no installation.
        fs::write(dir.path().join("small.bin"), b"xx").unwrap();
        assert_eq!(chosen(dir.path(), &machine(64, Some(24))).0, "large");
    }

    #[test]
    fn a_launch_is_checked_against_the_package_the_file_belongs_to() {
        let dir = tempfile::tempdir().unwrap();
        let catalogue = three();
        let check =
            |name: &str| check_launch(&catalogue, &dir.path().join(name), Some(RUNTIME), 10);
        fs::write(dir.path().join("middle.bin"), b"xxxxxxxx").unwrap();
        check("middle.bin").unwrap();
        // Another package's file, not whole and then changed; and no package's file.
        fs::write(dir.path().join("small.bin"), b"yy").unwrap();
        assert!(check("small.bin").unwrap_err().contains("changed"));
        fs::write(dir.path().join("small.bin"), b"yyyy").unwrap();
        assert!(check("small.bin").unwrap_err().contains("changed"));
        assert!(check("large.bin").unwrap_err().contains("missing"));
        assert!(check("other.bin").unwrap_err().contains("not part of"));
    }

    #[test]
    fn with_the_shipped_catalogue_nothing_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let shipped = catalogue();
        let hardware = machine(64, Some(24));
        assert!(
            shipped
                .choose(dir.path(), Some(&hardware), Some(RUNTIME), None)
                .is_none()
        );
    }

    const BODY: &[u8] = b"0123456789";

    /// How the test server answers a `Range` request.
    #[derive(Clone, Copy)]
    enum Ranges {
        Honoured,
        Ignored,
        WrongStart,
    }

    /// Serves [`BODY`] on this computer, noting the `Range` header of each request.
    async fn server(ranges: Ranges) -> (String, Arc<Mutex<Vec<Option<String>>>>) {
        use axum::http::{HeaderMap, StatusCode, header};
        use axum::response::IntoResponse;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/w",
            axum::routing::get(move |headers: HeaderMap| {
                let noted = Arc::clone(&noted);
                async move {
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string);
                    noted.lock().unwrap().push(range.clone());
                    let start = range.and_then(|range| {
                        range
                            .strip_prefix("bytes=")?
                            .strip_suffix('-')?
                            .parse::<usize>()
                            .ok()
                    });
                    let partial = |from: usize| {
                        let content = format!("bytes {from}-{}/{}", BODY.len() - 1, BODY.len());
                        (
                            StatusCode::PARTIAL_CONTENT,
                            [(header::CONTENT_RANGE, content)],
                            &BODY[from..],
                        )
                            .into_response()
                    };
                    match (ranges, start) {
                        (Ranges::Honoured, Some(from)) => partial(from),
                        (Ranges::WrongStart, Some(_)) => partial(1),
                        _ => BODY.into_response(),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/w", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, seen)
    }

    /// Fetches [`BODY`] over a part holding `part`; the result, the `Range` headers sent and
    /// what was kept.
    async fn resume(
        ranges: Ranges,
        part: &[u8],
    ) -> (Result<(), String>, Vec<Option<String>>, Option<Vec<u8>>) {
        let dir = tempfile::tempdir().unwrap();
        let (url, seen) = server(ranges).await;
        let mut file = package(BODY).files[0].clone();
        file.url = url;
        let path = part_path(dir.path(), &file);
        let target = dir.path().join(&file.name);
        fs::write(&path, part).unwrap();
        let result = fetch(&reqwest::Client::new(), &file, &path, &target).await;
        let seen = seen.lock().unwrap().clone();
        (result, seen, fs::read(&target).ok())
    }

    #[tokio::test]
    async fn an_interrupted_download_is_continued_when_the_range_is_honoured() {
        let (result, seen, kept) = resume(Ranges::Honoured, b"0123").await;
        result.unwrap();
        assert_eq!(seen, [Some("bytes=4-".to_string())]);
        assert_eq!(kept.as_deref(), Some(BODY));
    }

    #[tokio::test]
    async fn a_download_starts_over_when_the_range_is_not_honoured() {
        // The part is wrong, so keeping any of it would fail the hash.
        for ranges in [Ranges::Ignored, Ranges::WrongStart] {
            let (result, _, kept) = resume(ranges, b"zzzz").await;
            result.unwrap();
            assert_eq!(kept.as_deref(), Some(BODY));
        }
    }

    #[tokio::test]
    async fn a_continued_download_is_hashed_whole_before_it_is_kept() {
        let (result, _, kept) = resume(Ranges::Honoured, b"zzzz").await;
        assert!(result.unwrap_err().contains("deleted"));
        assert_eq!(kept, None);
        // A part already at full length is hashed, not believed.
        let (result, seen, kept) = resume(Ranges::Honoured, b"zzzzzzzzzz").await;
        result.unwrap();
        assert_eq!(seen, [None]);
        assert_eq!(kept.as_deref(), Some(BODY));
    }

    #[test]
    fn done_bytes_counts_finished_files_and_parts() {
        let dir = tempfile::tempdir().unwrap();
        let package = package(BODY);
        assert_eq!(package.done_bytes(dir.path()), 0);
        fs::write(dir.path().join("weights.bin.part"), b"0123").unwrap();
        assert_eq!(package.done_bytes(dir.path()), 4);
        fs::remove_file(dir.path().join("weights.bin.part")).unwrap();
        fs::write(dir.path().join("weights.bin"), BODY).unwrap();
        assert_eq!(package.done_bytes(dir.path()), 10);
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
