//! A small operator-owned journal of paused models. The daemon owns this directory while running.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use imperium_config::{DirectorySecrets, MAX_SECRET_FILE_BYTES, SecretName};
use serde::{Deserialize, Serialize};

use super::recovery::RecoveryPause;

#[cfg(test)]
pub(super) mod fixture;
mod paths;
#[cfg(test)]
mod tests;

pub use paths::{GPU_RECOVERY_DIR, prepare_gpu_recovery_dir};
use paths::{validate_directory, validate_file};

const VERSION: u32 = 1;
const MAX_MODEL_ID_BYTES: usize = 2048;
type Records = BTreeMap<String, RecoveryPause>;

pub(super) struct RecoveryStore {
    dir: PathBuf,
    paused: Records,
    clearing: Records,
    #[cfg(test)]
    pub(super) after_install: Option<AfterInstall>,
    #[cfg(test)]
    pub(super) boundary: Option<BoundaryHook>,
}

#[cfg(test)]
type AfterInstall = Box<dyn FnMut(SnapshotName, &Records) -> io::Result<()> + Send>;

#[cfg(test)]
type BoundaryHook = Box<dyn FnMut(Boundary) -> io::Result<()> + Send>;

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Boundary {
    VerifyReplacement(SnapshotName),
    BeforeClearRemoval,
    SyncClearRemoval,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapshotName {
    Paused,
    Clearing,
}

impl SnapshotName {
    fn filename(self) -> &'static str {
        match self {
            Self::Paused => "paused.json",
            Self::Clearing => "clearing.json",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    paused: Vec<Record>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    model_id: String,
    reason: RecoveryPause,
}

impl RecoveryStore {
    pub(super) fn open(data: &Path) -> io::Result<Self> {
        let dir = prepare_gpu_recovery_dir(data)?;
        let paused = read_records(&dir, SnapshotName::Paused)?;
        let clearing = read_records(&dir, SnapshotName::Clearing)?;
        Ok(Self {
            dir,
            paused,
            clearing,
            #[cfg(test)]
            after_install: None,
            #[cfg(test)]
            boundary: None,
        })
    }

    pub(super) fn records(&self) -> Records {
        let mut records = self.clearing.clone();
        records.extend(self.paused.clone());
        records
    }

    pub(super) fn pause(&mut self, model: String, reason: RecoveryPause) -> io::Result<()> {
        self.verify_unchanged(&model)?;
        let mut paused = self.paused.clone();
        paused.insert(model, reason);
        // Even matching contents can be awaiting a directory sync from a failed write.
        self.write(SnapshotName::Paused, paused)
    }

    pub(super) fn clear(&mut self, model: &str, cancelled: impl Fn() -> bool) -> io::Result<()> {
        self.verify_unchanged(model)?;
        live_request(&cancelled)?;
        let reason = self.paused.get(model).or_else(|| self.clearing.get(model));
        let Some(reason) = reason.copied() else {
            // The live pause never reached disk. A verified successful boot can still clear it.
            return Ok(());
        };
        self.preserve_other_intents(model)?;
        // The current intent remains durable through both replacement validation and sync.
        self.write(
            SnapshotName::Clearing,
            BTreeMap::from([(model.to_owned(), reason)]),
        )?;
        let mut paused = self.paused.clone();
        paused.remove(model);
        self.write(SnapshotName::Paused, paused)?;
        self.finish_clear(cancelled)
    }

    fn preserve_other_intents(&mut self, model: &str) -> io::Result<()> {
        // The final commit can unlink a single-model intent. Carry older unresolved entries
        // into paused.json before that intent file is replaced, so they remain blocked.
        let carry = self
            .clearing
            .keys()
            .any(|other| other != model && !self.paused.contains_key(other));
        if carry {
            self.write(SnapshotName::Paused, self.records())?;
        }
        Ok(())
    }

    fn finish_clear(&mut self, cancelled: impl Fn() -> bool) -> io::Result<()> {
        validate_directory(&self.dir)?;
        let name = SnapshotName::Clearing;
        let file = self.dir.join(name.filename());
        if read_records(&self.dir, name)? != self.clearing {
            return Err(invalid(
                "the GPU recovery intent changed before the clear committed",
            ));
        }
        #[cfg(test)]
        self.at_boundary(Boundary::BeforeClearRemoval)?;

        // Preparation and validation are complete. The last liveness check guards the only
        // operation that can release the pause on restart: unlinking the private intent.
        live_request(cancelled)?;
        if let Err(error) = fs::remove_file(&file) {
            // Local unlink is atomic. If its return value was ambiguous, only verified absence
            // in the healthy directory confirms that the requested removal took effect.
            validate_directory(&self.dir)?;
            match fs::symlink_metadata(&file) {
                Err(observed) if observed.kind() == io::ErrorKind::NotFound => {
                    tracing::warn!(kind = ?error.kind(), "GPU recovery clear confirmed by journal readback");
                }
                _ => return Err(error),
            }
        }

        self.clearing.clear();
        #[cfg(test)]
        let synced = self
            .at_boundary(Boundary::SyncClearRemoval)
            .and_then(|()| sync_directory(&self.dir));
        #[cfg(not(test))]
        let synced = sync_directory(&self.dir);
        // A final sync failure can restore the old intent after power loss. An ordinary
        // restart already sees the committed clear, so this cannot be reported as a failure.
        if let Err(error) = synced {
            tracing::warn!(kind = ?error.kind(), "GPU recovery clear committed but its last sync failed");
        }
        Ok(())
    }

    fn verify_unchanged(&self, model: &str) -> io::Result<()> {
        if !valid_model_id(model) {
            return Err(invalid("the model ID cannot be stored"));
        }
        validate_directory(&self.dir)?;
        if read_records(&self.dir, SnapshotName::Paused)? != self.paused
            || read_records(&self.dir, SnapshotName::Clearing)? != self.clearing
        {
            return Err(invalid(
                "the GPU recovery journal changed while the daemon was running",
            ));
        }
        Ok(())
    }

    fn write(&mut self, name: SnapshotName, records: Records) -> io::Result<()> {
        let replaced = replace_snapshot(&self.dir, name, &records);
        let installed = replaced.is_ok();
        let finished = replaced.and_then(|file| self.verify_install(name, &records, &file));

        // Reconcile every post-replacement error, including metadata and access validation.
        // A successful namespace operation supplies the expected snapshot even if the first
        // readback fails. Future writes verify it before updating anything. The clear intent
        // remains in effect on any failure here; only finish_clear can commit a clear.
        let visible = finished.is_ok()
            || validate_directory(&self.dir)
                .and_then(|()| read_records(&self.dir, name))
                .map_or(installed, |actual| actual == records);
        if visible {
            *match name {
                SnapshotName::Paused => &mut self.paused,
                SnapshotName::Clearing => &mut self.clearing,
            } = records;
        }
        finished
    }

    fn verify_install(
        &mut self,
        name: SnapshotName,
        #[cfg_attr(not(test), allow(unused_variables))] records: &Records,
        file: &fs::File,
    ) -> io::Result<()> {
        #[cfg(test)]
        self.at_boundary(Boundary::VerifyReplacement(name))?;
        validate_file(&self.dir.join(name.filename()), &file.metadata()?)?;
        #[cfg(test)]
        if let Some(hook) = self.after_install.as_mut() {
            hook(name, records)?;
        }
        file.sync_all()?;
        sync_directory(&self.dir)
    }

    #[cfg(test)]
    fn at_boundary(&mut self, boundary: Boundary) -> io::Result<()> {
        self.boundary.as_mut().map_or(Ok(()), |hook| hook(boundary))
    }
}

fn sync_directory(#[cfg_attr(not(unix), allow(unused_variables))] path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    Ok(())
}

fn replace_snapshot(dir: &Path, name: SnapshotName, records: &Records) -> io::Result<fs::File> {
    let snapshot = Snapshot {
        version: VERSION,
        paused: records
            .iter()
            .map(|(model, reason)| Record {
                model_id: model.clone(),
                reason: *reason,
            })
            .collect(),
    };
    let bytes = serde_json::to_vec_pretty(&snapshot).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_SECRET_FILE_BYTES {
        return Err(invalid(
            "the GPU recovery journal has reached its size limit",
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(windows)]
    imperium_ipc::restrict_to_current_user(temp.path())?;
    validate_file(temp.path(), &temp.as_file().metadata()?)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name.filename()))
        .map_err(|error| error.error)
}

fn read_records(dir: &Path, name: SnapshotName) -> io::Result<Records> {
    let file = dir.join(name.filename());
    match fs::symlink_metadata(&file) {
        Ok(meta) => validate_file(&file, &meta)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    }
    // Reuse the bounded no-follow reader. The file name is constant for arbitrary model IDs.
    let name = name
        .filename()
        .parse::<SecretName>()
        .map_err(io::Error::other)?;
    let text = DirectorySecrets::new(dir)
        .read(&name)
        .map_err(io::Error::other)?
        .ok_or_else(|| invalid("the GPU recovery journal disappeared or is empty"))?;
    let snapshot: Snapshot = serde_json::from_str(&text).map_err(io::Error::other)?;
    if snapshot.version != VERSION {
        return Err(invalid(
            "the GPU recovery journal has an unsupported version",
        ));
    }
    let mut records = BTreeMap::new();
    for Record { model_id, reason } in snapshot.paused {
        if !valid_model_id(&model_id) || records.insert(model_id, reason).is_some() {
            return Err(invalid(
                "the GPU recovery journal has an invalid or duplicate model ID",
            ));
        }
    }
    Ok(records)
}

fn valid_model_id(model: &str) -> bool {
    !model.is_empty() && model.len() <= MAX_MODEL_ID_BYTES
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn live_request(cancelled: impl Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "the model test was cancelled",
        ));
    }
    Ok(())
}
