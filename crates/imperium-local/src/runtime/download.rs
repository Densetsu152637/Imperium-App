use super::*;

/// Progress: the build being installed, bytes downloaded so far, and its assets' total size.
pub type Progress<'a> = &'a (dyn Fn(&str, u64, u64) + Send + Sync);

/// Downloads `asset` to `file`, checking it against its digest as it arrives; `offset` is what
/// earlier assets of the same build already downloaded.
pub(crate) async fn download(
    http: &reqwest::Client,
    asset: &Asset,
    file: &Path,
    report: &(dyn Fn(u64) + Send + Sync),
    offset: u64,
) -> Result<(), InstallError> {
    let expected = expected_sha256(asset)?;
    let fail = |error: String| InstallError::Download(asset.name.clone(), error);
    let request = http
        .get(&asset.url)
        .header("Accept", "application/octet-stream")
        .header("User-Agent", USER_AGENT);
    let response = github::send(request).await.map_err(fail)?;
    let mut out = std::fs::File::create(file).map_err(io(file.display().to_string()))?;
    let mut hasher = Sha256::new();
    let mut body = response.bytes_stream();
    let mut done = 0u64;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|error| fail(error.to_string()))?;
        done += chunk.len() as u64;
        report(offset + done);
        hasher.update(&chunk);
        out.write_all(&chunk)
            .map_err(io(file.display().to_string()))?;
    }
    drop(out);
    let actual = hex(&hasher.finalize());
    if actual != expected {
        let _ = std::fs::remove_file(file);
        return Err(InstallError::Checksum {
            file: asset.name.clone(),
            expected,
            actual,
        });
    }
    Ok(())
}

/// Where an install puts a build.
#[derive(Debug, Clone)]
pub enum Place {
    /// Under the data folder, `runtimes/llama.cpp/<release>/imperium-runtime-llama.cpp-<pack>`,
    /// replacing an earlier install of the same build.
    Managed(PathBuf),
    /// In a new folder `<container>/<release>` next to the user's own llama.cpp folders (an
    /// update of a `custom_path`): never replaces anything, and refuses when it exists.
    Beside(PathBuf),
    /// As [`Place::Managed`] under a staging data folder, also keeping each verified archive in
    /// [`kept_archives`] so the machine-wide install can check and unpack it again itself
    /// ([`crate::runtime_shared`]).
    KeepArchives(PathBuf),
}

/// Where [`Place::KeepArchives`] under `data_dir` keeps the downloaded archives of `pack`.
pub fn kept_archives(data_dir: &Path, pack: &str) -> PathBuf {
    data_dir.join("archives").join(pack)
}

impl Place {
    /// Where `pack` of `release` is installed.
    pub fn target(&self, release: &str, pack: &str) -> PathBuf {
        match self {
            Place::Managed(data_dir) | Place::KeepArchives(data_dir) => {
                pack_dir_in(data_dir, release, pack)
            }
            Place::Beside(container) => container.join(release),
        }
    }

    /// The folder the download is unpacked in before it moves to its place: on the same volume
    /// as the target, so the move is a rename.
    fn staging(&self, release: &str, pack: &str) -> PathBuf {
        match self {
            Place::Managed(data_dir) | Place::KeepArchives(data_dir) => {
                release_root(data_dir, release).join(format!(".staging-{pack}"))
            }
            Place::Beside(container) => container.join(format!(".imperium-staging-{release}")),
        }
    }

    /// Removes the folder of `release` when nothing is left in it (a failed install).
    pub(super) fn tidy(&self, release: &str) {
        if let Place::Managed(data_dir) | Place::KeepArchives(data_dir) = self {
            let _ = std::fs::remove_dir(release_root(data_dir, release));
        }
    }

    fn replaces(&self) -> bool {
        !matches!(self, Place::Beside(_))
    }
}

/// Downloads and verifies `selection`'s assets and installs them as its build at `place`,
/// replacing an earlier install only once everything is in place (and, for [`Place::Beside`],
/// never replacing anything). Returns the path of `llama-server`.
pub async fn install_selection(
    http: &reqwest::Client,
    place: &Place,
    selection: &Selection,
    progress: Progress<'_>,
) -> Result<PathBuf, InstallError> {
    let pack = selection.pack.as_str();
    let target = place.target(&selection.release, pack);
    let in_the_way = || {
        InstallError::Io(
            target.display().to_string(),
            std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "already exists; Imperium never replaces a folder it did not install",
            ),
        )
    };
    if matches!(place, Place::Beside(_)) && std::fs::symlink_metadata(&target).is_ok() {
        return Err(in_the_way());
    }
    let staging = place.staging(&selection.release, pack);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(io(staging.display().to_string()))?;
    let keep = match place {
        Place::KeepArchives(data_dir) => Some(kept_archives(data_dir, pack)),
        _ => None,
    };
    let result = stage(http, selection, &staging, progress, keep.as_deref()).await;
    let installed = match result {
        Ok(staged) => {
            if place.replaces() {
                let _ = std::fs::remove_dir_all(&target);
            }
            // Beside the user's folders, one that appeared meanwhile is not replaced.
            if matches!(place, Place::Beside(_)) && std::fs::symlink_metadata(&target).is_ok() {
                Err(in_the_way())
            } else {
                std::fs::rename(&staged, &target)
                    .map_err(io(target.display().to_string()))
                    .map(|()| server_in(&target))
            }
        }
        Err(error) => Err(error),
    };
    let _ = std::fs::remove_dir_all(&staging);
    place.tidy(&selection.release);
    installed
}

/// Downloads and unpacks into `staging`; returns the build's folder there. With `keep`, the
/// verified archives are moved into that folder (emptied first) instead of being deleted.
pub(super) async fn stage(
    http: &reqwest::Client,
    selection: &Selection,
    staging: &Path,
    progress: Progress<'_>,
    keep: Option<&Path>,
) -> Result<PathBuf, InstallError> {
    let pack = selection.pack.as_str();
    let total = selection.total_bytes();
    let report = |done: u64| progress(pack, done, total);
    report(0);
    let mut offset = 0;
    let mut archives = Vec::new();
    for asset in &selection.assets {
        check_origin(&selection.api, asset)?;
        let archive = staging.join(&asset.name);
        download(http, asset, &archive, &report, offset).await?;
        offset += asset.size;
        archives.push(archive);
    }
    let (assembled, staged) = (selection.clone(), staging.to_path_buf());
    let unpacked = archives.clone();
    let built = tokio::task::spawn_blocking(move || assemble(&assembled, &unpacked, &staged))
        .await
        .map_err(|error| InstallError::Io(pack.to_string(), std::io::Error::other(error)))??;
    if let Some(keep) = keep {
        let _ = std::fs::remove_dir_all(keep);
        std::fs::create_dir_all(keep).map_err(io(keep.display().to_string()))?;
        for archive in &archives {
            let to = keep.join(archive.file_name().unwrap_or_default());
            std::fs::rename(archive, &to).map_err(io(to.display().to_string()))?;
        }
    } else {
        for archive in &archives {
            let _ = std::fs::remove_file(archive);
        }
    }
    Ok(built)
}
