//! The secret scan of a git bundle before it leaves the computer: every new object is read and
//! searched, and so are the names of the files in every new commit. It is used by
//! [`crate::wire_snapshot`] and is the scan for any bundle entry holding a pack.
//!
//! Only certain findings and known values count here. A hit is reported by path or object id,
//! never by the text found.

use std::path::{Path, PathBuf};

use imperium_api::secrets;

use crate::safe_git::{command, run, run_with_input, text};

/// Whether bytes hold one of the secret values this computer knows, in any encoding the caller
/// looks for. A caller with no such set answers `false`; certain credential shapes are searched
/// for either way.
pub type Known<'a> = &'a dyn Fn(&[u8]) -> bool;

/// What a certain look at `bytes` finds: a known value, or a credential's certain shape. The
/// second reading finds text stored two bytes to a character.
pub(crate) fn certain_in(bytes: &[u8], known: Known<'_>) -> Option<&'static str> {
    if known(bytes) {
        return Some("a stored secret");
    }
    let narrowed: Vec<u8> = bytes.iter().copied().filter(|byte| *byte != 0).collect();
    [bytes, narrowed.as_slice()]
        .into_iter()
        .find_map(|bytes| secrets::certain(&String::from_utf8_lossy(bytes)))
}

/// A folder of its own under `scratch`, removed with everything in it when dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(scratch: &Path) -> Result<Self, String> {
        if !scratch.is_absolute() {
            return Err("the scratch folder must be an absolute path".into());
        }
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|_| "no random numbers".to_string())?;
        let dir = scratch.join(format!("wire-{}", imperium_api::encoding::hex(&random)));
        std::fs::create_dir_all(&dir).map_err(|error| format!("scratch folder: {error}"))?;
        Ok(Scratch(dir))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether `id` is a full object id, so it can never be read as an option or a revision
/// expression.
pub(crate) fn is_object_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What a bundle's header names.
#[derive(Debug, Default)]
pub(crate) struct Header {
    pub(crate) prerequisites: Vec<String>,
    /// Each head: the object and the ref.
    pub(crate) heads: Vec<(String, String)>,
}

/// The header of the bundle at `bundle`.
pub(crate) fn header(bundle: &Path) -> Result<Header, String> {
    use std::io::{BufRead, Read};
    let bad = || "not a git bundle".to_string();
    let file = std::fs::File::open(bundle).map_err(|error| format!("the bundle: {error}"))?;
    let mut lines = std::io::BufReader::new(file.take(1 << 20)).split(b'\n');
    let first = lines.next().and_then(Result::ok).ok_or_else(bad)?;
    if first != b"# v2 git bundle" && first != b"# v3 git bundle" {
        return Err(bad());
    }
    let mut header = Header::default();
    for line in lines {
        let line = String::from_utf8_lossy(&line.map_err(|_| bad())?).into_owned();
        if line.is_empty() {
            return Ok(header);
        }
        if line.starts_with('@') {
            // A filtered bundle leaves objects out, so it cannot be scanned whole.
            if line.starts_with("@filter") {
                return Err(bad());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix('-') {
            let id = rest.split(' ').next().unwrap_or_default();
            if !is_object_id(id) {
                return Err(bad());
            }
            header.prerequisites.push(id.to_string());
        } else {
            let (id, name) = line.split_once(' ').ok_or_else(bad)?;
            if !is_object_id(id) {
                return Err(bad());
            }
            header.heads.push((id.to_string(), name.to_string()));
        }
    }
    Err(bad())
}

/// A bare repository under `scratch` holding the bundle's objects, with `source`'s objects as
/// alternates. `source` is only read.
pub(crate) fn unbundled(
    source: &Path,
    bundle: &Path,
    scratch: &Scratch,
) -> Result<PathBuf, String> {
    let format = text(&run(
        command(source).args(["rev-parse", "--show-object-format"])
    )?);
    let common = text(&run(
        command(source).args(["rev-parse", "--git-common-dir"])
    )?);
    let objects = source
        .join(common)
        .join("objects")
        .canonicalize()
        .map_err(|error| format!("the repository's objects: {error}"))?;
    let objects = crate::safe_git::plain(&objects);
    let repo = scratch.path().join("repo");
    std::fs::create_dir_all(&repo).map_err(|error| format!("scratch folder: {error}"))?;
    run(command(&repo)
        .args(["init", "--quiet", "--bare"])
        .arg(format!("--object-format={format}")))?;
    let alternates = format!("{}\n", objects.to_string_lossy().replace('\\', "/"));
    std::fs::write(repo.join("objects/info/alternates"), alternates)
        .map_err(|error| format!("scratch folder: {error}"))?;
    unbundle(&repo, bundle)?;
    Ok(repo)
}

/// Adds the bundle's objects to the repository at `dir`, checking each. No ref is written.
pub(crate) fn unbundle(dir: &Path, bundle: &Path) -> Result<(), String> {
    run(command(dir)
        .args([
            "-c",
            "transfer.fsckObjects=true",
            "-c",
            "fetch.fsckObjects=true",
        ])
        .args(["bundle", "unbundle"])
        .arg(bundle))
    .map(|_| ())
}

/// The objects `ids` of the repository at `dir`, each with its kind and contents, given to
/// `each` in order.
pub(crate) fn read_objects(
    dir: &Path,
    ids: &[String],
    mut each: impl FnMut(&str, &str, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    const BATCH: usize = 64;
    let cut = || "git cut an object short".to_string();
    for batch in ids.chunks(BATCH) {
        let input: Vec<u8> = batch
            .iter()
            .flat_map(|id| format!("{id}\n").into_bytes())
            .collect();
        let out = run_with_input(command(dir).args(["cat-file", "--batch"]), input)?;
        let mut rest = out.as_slice();
        for id in batch {
            let end = rest.iter().position(|b| *b == b'\n').ok_or_else(cut)?;
            let head = String::from_utf8_lossy(&rest[..end]).into_owned();
            let mut parts = head.split(' ').skip(1);
            let kind = parts.next().ok_or_else(cut)?;
            let size: usize = parts
                .next()
                .and_then(|size| size.parse().ok())
                .ok_or_else(|| format!("object {id} is missing"))?;
            let body = rest.get(end + 1..end + 1 + size).ok_or_else(cut)?;
            each(id, kind, body)?;
            rest = rest.get(end + size + 2..).ok_or_else(cut)?;
        }
    }
    Ok(())
}

/// Scans the written bundle at `bundle`, made from the repository at `source`: every object over
/// its heads minus its prerequisites, and every file name in every commit among them. `Err` names
/// where the hit is. The caller deletes the bundle on any error.
pub fn scan_bundle(
    source: &Path,
    bundle: &Path,
    scratch: &Path,
    known: Known<'_>,
) -> Result<(), String> {
    let header = header(bundle)?;
    if header.heads.is_empty() {
        return Err("the bundle has no head".into());
    }
    let scratch = Scratch::new(scratch)?;
    let repo = unbundled(source, bundle, &scratch)?;
    let range = |command: &mut std::process::Command| {
        command.args(header.heads.iter().map(|(id, _)| id));
        command.args(header.prerequisites.iter().map(|id| format!("^{id}")));
    };
    for (_, name) in &header.heads {
        if certain_in(name.as_bytes(), known).is_some() {
            return Err("the final scan found a secret in a ref name".into());
        }
    }
    let mut commits = command(&repo);
    commits.arg("rev-list");
    range(&mut commits);
    let commits = text(&run(&mut commits)?);
    let mut paths = std::collections::HashMap::new();
    for commit in commits.lines() {
        let out = run(command(&repo).args(["ls-tree", "-r", "-t", "-z", "--full-tree", commit]))?;
        for record in out.split(|b| *b == 0).filter(|record| !record.is_empty()) {
            let tab = record.iter().position(|b| *b == b'\t').unwrap_or(0);
            let (meta, path) = record.split_at(tab);
            let path = &path[path.len().min(1)..];
            // The name is not repeated: it holds the secret.
            if certain_in(path, known).is_some() {
                return Err("the final scan found a secret in a file name".into());
            }
            if let Some(id) = String::from_utf8_lossy(meta).split(' ').nth(2) {
                paths.insert(id.to_string(), String::from_utf8_lossy(path).into_owned());
            }
        }
    }
    let mut objects = command(&repo);
    objects.args(["rev-list", "--objects"]);
    range(&mut objects);
    let ids: Vec<String> = text(&run(&mut objects)?)
        .lines()
        .filter_map(|line| line.split(' ').next())
        .map(str::to_string)
        .collect();
    read_objects(&repo, &ids, |id, kind, body| {
        // A tree's names were read above.
        let found = match kind {
            "blob" | "commit" => certain_in(body, known),
            "tree" => None,
            _ => return Err("the bundle holds an object that is not expected".into()),
        };
        match found {
            Some(what) => {
                let place = paths.get(id).map_or(id, String::as_str);
                Err(format!("the final scan found {what} in {place}"))
            }
            None => Ok(()),
        }
    })
}
