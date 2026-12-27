use super::*;

/// Builds `selection`'s folder in `staging` from its verified `archives` (in the order of its
/// assets): llama.cpp's archive unpacked as `bin/`, its companions' files merged in beside
/// `llama-server`, and `imperium-runtime.json` recording the assets. Returns the build's folder.
/// The same archives always give the same folder, so the machine-wide install can build it again
/// from archives it checked itself.
pub(crate) fn assemble(
    selection: &Selection,
    archives: &[PathBuf],
    staging: &Path,
) -> Result<PathBuf, InstallError> {
    let pack = selection.pack.as_str();
    let mut unpacked = Vec::new();
    for (index, archive) in archives.iter().enumerate() {
        let into = staging.join(format!("unpacked-{index}"));
        extract(archive, &into)?;
        unpacked.push(into);
    }
    let main = selection
        .assets
        .first()
        .ok_or_else(|| InstallError::MissingServer(pack.to_string()))?;
    let first = unpacked
        .first()
        .ok_or_else(|| InstallError::MissingServer(main.name.clone()))?;
    let server_dir =
        find_server_dir(first, 3).ok_or_else(|| InstallError::MissingServer(main.name.clone()))?;
    let built = staging.join(archive_name(pack));
    let bin = built.join("bin");
    std::fs::create_dir_all(&built).map_err(io(built.display().to_string()))?;
    std::fs::rename(&server_dir, &bin).map_err(io(bin.display().to_string()))?;
    // The CUDA runtime libraries go beside llama-server, where it looks for them.
    for companion in &unpacked[1..] {
        merge_into(&content_root(companion), &bin)?;
    }
    for folder in &unpacked {
        let _ = std::fs::remove_dir_all(folder);
    }
    let manifest = serde_json::json!({
        "llama_cpp_ref": selection.release,
        "repository": LLAMA_CPP_REPOSITORY,
        "assets": selection.assets.iter().map(|asset| serde_json::json!({
            "name": asset.name,
            "digest": asset.digest,
        })).collect::<Vec<_>>(),
    });
    let manifest_path = built.join("imperium-runtime.json");
    std::fs::write(&manifest_path, manifest.to_string())
        .map_err(io(manifest_path.display().to_string()))?;
    Ok(built)
}

/// The folder holding `llama-server`, searched `depth` folders deep.
pub(super) fn find_server_dir(dir: &Path, depth: usize) -> Option<PathBuf> {
    let exe = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
    // A symlinked server or folder is not followed.
    if std::fs::symlink_metadata(dir.join(&exe)).is_ok_and(|meta| meta.is_file()) {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs.iter()
        .find_map(|child| find_server_dir(child, depth - 1))
}

/// `dir`, or the single folder it holds (repeatedly), so an archive's top folder is skipped.
pub(crate) fn content_root(dir: &Path) -> PathBuf {
    let mut dir = dir.to_path_buf();
    loop {
        let entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        match entries.as_slice() {
            [only] if only.is_dir() => dir = only.clone(),
            _ => return dir,
        }
    }
}

/// Moves everything in `from` into `into`, replacing what is there.
pub(super) fn merge_into(from: &Path, into: &Path) -> Result<(), InstallError> {
    for entry in std::fs::read_dir(from).map_err(io(from.display().to_string()))? {
        let entry = entry.map_err(io(from.display().to_string()))?;
        let target = into.join(entry.file_name());
        if target.is_dir() {
            let _ = std::fs::remove_dir_all(&target);
        } else if target.exists() {
            let _ = std::fs::remove_file(&target);
        }
        std::fs::rename(entry.path(), &target).map_err(io(target.display().to_string()))?;
    }
    Ok(())
}
