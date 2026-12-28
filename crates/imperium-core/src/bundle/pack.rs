//! The session's checkpoints as thin git bundles inside a session bundle.
//!
//! A pack holds the chosen checkpoint refs with every recorded parent as a prerequisite, so no
//! history from before a checkpoint ships. Every object a checkpoint would add is read before the
//! pack is made; a checkpoint with a finding, or with a binary file the user did not opt in, is
//! left out whole. The written pack is scanned again by [`crate::pack_scan`]. A reason names a
//! file, never what was found in it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use imperium_protocol::methods::{RedactionArtefact, SessionBundleParams, SessionCheckpoint};
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use super::BundleError;
use crate::export::redaction::FinalScan;
use crate::pack_scan::{self, Scratch};
use crate::safe_git::{command, run, text};
use crate::state::DaemonState;

/// The bundle entry that lists what is in the packs and what was left out.
pub(super) const LISTING: &str = "checkpoints.json";

/// What a preview calls the checkpoints. No artefact's name holds a `/`, so the names under
/// this one are told from artefacts.
const SHOWN: &str = "checkpoints";

/// One repository's pack, in a file.
pub(super) struct PackFile {
    /// Its entry name in the bundle.
    pub(super) name: String,
    pub(super) path: PathBuf,
    /// The repository it was made from.
    pub(super) source: PathBuf,
    pub(super) size: u64,
    pub(super) sha256: String,
}

pub(super) struct Packed {
    pub(super) files: Vec<PackFile>,
    /// What the preview shows: each checkpoint, the files of the included ones, and why there is
    /// no pack when there is none.
    pub(super) listing: Vec<RedactionArtefact>,
    /// [`LISTING`].
    pub(super) manifest: Vec<u8>,
    /// Holds the pack files.
    _scratch: Scratch,
}

#[derive(Serialize)]
struct Included {
    number: u32,
    repository: usize,
    /// None for a checkpoint of a repository that had no commit: its whole tree is packed.
    prerequisite: Option<String>,
    pack: String,
}

#[derive(Serialize)]
struct LeftOut {
    number: u32,
    repository: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    reason: String,
}

#[derive(Serialize)]
struct Listing {
    included: Vec<Included>,
    left_out: Vec<LeftOut>,
}

/// Why a checkpoint is left out.
struct Refusal {
    file: Option<String>,
    reason: String,
    /// Only binary files stand in the way, so the user can opt it in.
    binary: bool,
}

impl Refusal {
    fn of(reason: impl Into<String>) -> Self {
        Refusal {
            file: None,
            reason: reason.into(),
            binary: false,
        }
    }
}

/// A checkpoint that passed the look at its objects.
struct Chosen {
    number: u32,
    repository: usize,
    reference: String,
    prerequisite: Option<String>,
    paths: Vec<String>,
}

/// What a preview and the build it allows must agree on besides the session itself.
pub(super) fn digest(params: &SessionBundleParams, checkpoints: &[SessionCheckpoint]) -> [u8; 32] {
    let chosen: BTreeSet<u32> = params.checkpoints.iter().copied().collect();
    let recorded: Vec<_> = checkpoints
        .iter()
        .map(|checkpoint| {
            let commits: Vec<_> = checkpoint
                .repos
                .iter()
                .map(|repo| (&repo.root, &repo.commit))
                .collect();
            (checkpoint.number, commits)
        })
        .collect();
    let bytes =
        serde_json::to_vec(&(params.include_checkpoints, chosen, recorded)).unwrap_or_default();
    Sha256::digest(bytes).into()
}

/// The repository index in `refs/imperium/checkpoints/<session>/<n>[-<k>]`, or none when
/// `reference` is not this session's checkpoint `number`.
fn repository_index(reference: &str, session: &str, number: u32) -> Option<usize> {
    let prefix = format!("{}/{session}/{number}", crate::checkpoints::REF_PREFIX);
    match reference.strip_prefix(&prefix)? {
        "" => Some(0),
        rest => rest.strip_prefix('-')?.parse().ok(),
    }
}

/// Packs what of `checkpoints` may be shared. `opted` are the numbers whose binary files the
/// user accepted unread.
pub(super) fn build(
    state: &DaemonState,
    session: &str,
    checkpoints: &[SessionCheckpoint],
    opted: &[u32],
    scan: &FinalScan,
) -> Result<Packed, BundleError> {
    let scratch =
        Scratch::new(&state.data_dir().join("pack-scratch")).map_err(BundleError::Pack)?;
    let mut repositories: BTreeMap<usize, (PathBuf, Vec<Chosen>)> = BTreeMap::new();
    let mut left_out = Vec::new();
    let mut listing = Vec::new();
    for checkpoint in checkpoints {
        let number = checkpoint.number;
        for repo in &checkpoint.repos {
            let top = PathBuf::from(&repo.root);
            let index = repository_index(&repo.reference, session, number);
            let examined = match index {
                None => Err(Refusal::of("its record does not name this session's ref")),
                Some(index) => match repositories.get(&index) {
                    Some((other, _)) if *other != top => Err(Refusal::of(
                        "its repository is not the one the others are in",
                    )),
                    _ => examine(
                        &top,
                        &repo.reference,
                        &repo.commit,
                        opted.contains(&number),
                        scan,
                    ),
                },
            };
            let index = index.unwrap_or(0);
            match examined {
                Ok((prerequisite, paths)) => {
                    let chosen = Chosen {
                        number,
                        repository: index,
                        reference: repo.reference.clone(),
                        prerequisite,
                        paths,
                    };
                    repositories
                        .entry(index)
                        .or_insert_with(|| (top, Vec::new()))
                        .1
                        .push(chosen);
                }
                Err(refusal) => {
                    let reason = match &refusal.file {
                        Some(file) => format!("{file}: {}", refusal.reason),
                        None => refusal.reason.clone(),
                    };
                    listing.push(shown(
                        format!("{SHOWN}/{number}-{index}"),
                        refusal.binary,
                        Some(reason),
                    ));
                    left_out.push(LeftOut {
                        number,
                        repository: index,
                        file: refusal.file,
                        reason: refusal.reason,
                    });
                }
            }
        }
    }

    let mut files = Vec::new();
    let mut included = Vec::new();
    for (index, (top, chosen)) in repositories {
        let name = match index {
            0 => "checkpoints.pack".to_string(),
            _ => format!("checkpoints-{index}.pack"),
        };
        let path = scratch.path().join(&name);
        let parents: BTreeSet<&str> = chosen
            .iter()
            .filter_map(|chosen| chosen.prerequisite.as_deref())
            .collect();
        run(command(&top)
            .args(["bundle", "create", "--quiet"])
            .arg(&path)
            .args(chosen.iter().map(|chosen| chosen.reference.as_str()))
            .args(parents.iter().map(|parent| format!("^{parent}"))))
        .map_err(BundleError::Pack)?;
        let mut digest = Sha256::new();
        let mut file = File::open(&path)?;
        let size = copy_hashing(&mut file, &mut digest)?;
        for chosen in chosen {
            let label = format!("{SHOWN}/{}-{}", chosen.number, chosen.repository);
            listing.push(shown(label.clone(), false, None));
            listing.extend(
                chosen
                    .paths
                    .iter()
                    .map(|file| shown(format!("{label}/{file}"), false, None)),
            );
            included.push(Included {
                number: chosen.number,
                repository: chosen.repository,
                prerequisite: chosen.prerequisite,
                pack: name.clone(),
            });
        }
        files.push(PackFile {
            name,
            path,
            source: top,
            size,
            sha256: imperium_api::encoding::hex(&digest.finalize()),
        });
    }
    if files.is_empty() {
        let why = match checkpoints.is_empty() {
            true => "no pack: the session has no checkpoints",
            false => "no pack: every checkpoint was left out",
        };
        listing.push(shown(SHOWN.to_string(), false, Some(why.to_string())));
    }
    let manifest = serde_json::to_vec_pretty(&Listing { included, left_out })?;
    Ok(Packed {
        files,
        listing,
        manifest,
        _scratch: scratch,
    })
}

/// A line of the preview: included when there is no `reason` to leave it out.
fn shown(name: String, binary: bool, reason: Option<String>) -> RedactionArtefact {
    RedactionArtefact {
        name,
        binary,
        included: reason.is_none(),
        reason,
    }
}

fn copy_hashing(file: &mut File, digest: &mut Sha256) -> std::io::Result<u64> {
    let mut buffer = vec![0; 1 << 16];
    let mut size = 0;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(size);
        }
        digest.update(&buffer[..read]);
        size += read as u64;
    }
}

/// Reads every object checkpoint `commit` adds over its parent. Gives the parent and the paths
/// of the files it adds or changes.
fn examine(
    top: &Path,
    reference: &str,
    commit: &str,
    binary_accepted: bool,
    scan: &FinalScan,
) -> Result<(Option<String>, Vec<String>), Refusal> {
    let unreadable = |_| Refusal::of("its commit could not be read");
    if !pack_scan::is_object_id(commit) {
        return Err(Refusal::of("its record does not name a commit"));
    }
    let kept = run(command(top).args(["rev-parse", "--verify", "--quiet", reference]))
        .map_err(|_| Refusal::of("its ref is gone"))?;
    if text(&kept) != commit {
        return Err(Refusal::of("its ref was moved"));
    }
    let parents =
        run(command(top).args(["rev-list", "--parents", "-n", "1", commit])).map_err(unreadable)?;
    let prerequisite = text(&parents).split_whitespace().nth(1).map(str::to_string);

    let tree = run(command(top).args(["ls-tree", "-r", "-t", "-z", "--full-tree", commit]))
        .map_err(unreadable)?;
    // Every entry: two files may hold the same object.
    let mut entries: Vec<(String, &[u8], bool)> = Vec::new();
    for record in tree.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            return Err(Refusal::of("its files could not be listed"));
        };
        let (meta, path) = (&record[..tab], &record[tab + 1..]);
        let meta = String::from_utf8_lossy(meta);
        let mut parts = meta.split(' ').skip(1);
        let file = parts.next() == Some("blob");
        let id = parts.next().unwrap_or_default().to_string();
        entries.push((id, path, file));
    }
    let paths: HashMap<&str, &[u8]> = entries
        .iter()
        .map(|(id, path, _)| (id.as_str(), *path))
        .collect();

    let mut objects = command(top);
    objects.args(["rev-list", "--objects", commit]);
    if let Some(parent) = &prerequisite {
        objects.arg(format!("^{parent}"));
    }
    let ids: Vec<String> = text(&run(&mut objects).map_err(unreadable)?)
        .lines()
        .filter_map(|line| line.split(' ').next())
        .map(str::to_string)
        .collect();

    // A tree's names are part of the pack even when the file's blob is not.
    if entries
        .iter()
        .any(|(_, path, _)| scan.text_holds_secret(path))
    {
        return Err(Refusal::of("a file's name holds a secret, or is not text"));
    }

    let mut refusal: Option<Refusal> = None;
    let mut binary: Option<String> = None;
    pack_scan::read_objects(top, &ids, |id, kind, body| {
        let file = paths
            .get(id)
            .map(|p| String::from_utf8_lossy(p).into_owned());
        let found = match kind {
            "tree" => false,
            "blob"
                if body[..body.len().min(8192)].contains(&0)
                    || std::str::from_utf8(body).is_err() =>
            {
                binary.get_or_insert_with(|| file.clone().unwrap_or_default());
                scan.bytes_hold_secret(body)
                    || pack_scan::certain_in(body, &|bytes| scan.bytes_hold_secret(bytes)).is_some()
            }
            "blob" | "commit" => scan.text_holds_secret(body),
            _ => return Err("an object that is not expected".into()),
        };
        if found {
            refusal.get_or_insert(Refusal {
                file,
                reason: "it holds a secret".into(),
                binary: false,
            });
        }
        Ok(())
    })
    .map_err(|_| Refusal::of("its objects could not be read"))?;
    if let Some(refusal) = refusal {
        return Err(refusal);
    }
    if let Some(file) = binary.filter(|_| !binary_accepted) {
        return Err(Refusal {
            file: Some(file),
            reason: "a binary file, which is not scanned as text: opt this checkpoint in to \
                     share it"
                .into(),
            binary: true,
        });
    }
    let added: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    let mut files: Vec<String> = entries
        .iter()
        .filter(|(id, _, file)| *file && added.contains(id.as_str()))
        .map(|(_, path, _)| String::from_utf8_lossy(path).into_owned())
        .collect();
    files.sort();
    Ok((prerequisite, files))
}

/// The `pack` scanner of the final check: the entry as the bundle holds it, unpacked and read
/// by [`pack_scan::scan_bundle`]. Anything it cannot read counts as a finding.
pub(super) fn holds_secret(packed: &PackFile, entry: &mut impl Read, scan: &FinalScan) -> bool {
    let Some(folder) = packed.path.parent() else {
        return true;
    };
    let copy = folder.join("final.pack");
    let written = File::create(&copy).and_then(|mut file| std::io::copy(entry, &mut file));
    let found = written.is_err()
        || pack_scan::scan_bundle(&packed.source, &copy, folder, &|bytes| {
            scan.bytes_hold_secret(bytes)
        })
        .is_err();
    let _ = std::fs::remove_file(copy);
    found
}
