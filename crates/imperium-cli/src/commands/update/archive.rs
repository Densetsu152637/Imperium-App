//! Unpacks a verified CLI archive (`imperium-<platform>.tar.gz`, everything under one folder).
//! Only plain files and folders inside the target are written; anything else refuses the archive.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};

/// The most bytes an archive may unpack to.
const UNPACKED_LIMIT: u64 = 4 * 1024 * 1024 * 1024;

/// Where `entry` goes under `target`, or an error when it is not inside `folder`.
fn place(entry: &Path, folder: &str, target: &Path) -> anyhow::Result<PathBuf> {
    let mut parts = entry.components().filter(|c| *c != Component::CurDir);
    if parts.next() != Some(Component::Normal(folder.as_ref())) {
        bail!(
            "the archive has an entry outside {folder}: {}",
            entry.display()
        );
    }
    let mut out = target.to_path_buf();
    for part in parts {
        match part {
            Component::Normal(name) if !name.to_string_lossy().contains(['\\', ':']) => {
                out.push(name);
            }
            _ => bail!("the archive has an unsafe entry: {}", entry.display()),
        }
    }
    Ok(out)
}

pub(super) fn unpack(bytes: &[u8], folder: &str, target: &Path) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut left = UNPACKED_LIMIT;
    for entry in archive.entries().context("the archive could not be read")? {
        let mut entry = entry?;
        let path = place(&entry.path()?, folder, target)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        if !kind.is_file() {
            bail!(
                "the archive has a link or a special file: {}",
                path.display()
            );
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::File::create_new(&path)
            .with_context(|| format!("could not write {}", path.display()))?;
        let written = std::io::copy(&mut (&mut entry).take(left + 1), &mut file)?;
        left = left
            .checked_sub(written)
            .context("the archive unpacks to too much")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if entry.header().mode()? & 0o111 == 0 {
                0o644
            } else {
                0o755
            };
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_stay_inside_the_target() {
        let target = Path::new("t");
        let ok = |path: &str| place(Path::new(path), "imperium-x", target);
        assert_eq!(
            ok("imperium-x/policy/a").unwrap(),
            target.join("policy").join("a")
        );
        for bad in [
            "other/a",
            "imperium-x/../a",
            "/imperium-x/a",
            "imperium-x/a\\..\\b",
            "imperium-x/C:a",
        ] {
            assert!(ok(bad).is_err(), "{bad}");
        }
    }

    fn archive(kind: tar::EntryType) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(if kind.is_file() { 2 } else { 0 });
        header.set_mode(0o755);
        if kind.is_symlink() {
            header.set_link_name("/etc/passwd").unwrap();
        }
        let data: &[u8] = if kind.is_file() { b"hi" } else { b"" };
        builder
            .append_data(&mut header, "imperium-x/imperium", data)
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn files_are_written_and_links_refused() {
        let dir = tempfile::tempdir().unwrap();
        unpack(&archive(tar::EntryType::Regular), "imperium-x", dir.path()).unwrap();
        assert_eq!(fs::read(dir.path().join("imperium")).unwrap(), b"hi");
        let dir = tempfile::tempdir().unwrap();
        let link = archive(tar::EntryType::Symlink);
        assert!(unpack(&link, "imperium-x", dir.path()).is_err());
    }
}
