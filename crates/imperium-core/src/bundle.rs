//! `session.bundle`: a session as one `.imperium-session` file to hand to someone else.
//!
//! A bundle is a ZIP of the redacted session: `manifest.json`, `journal.jsonl`,
//! `conversation.json`, `turns.jsonl`, `agents/` and `artefacts/`. It is made from the redaction
//! pass ([`crate::export::redaction`]) and never from the session's own files, which hold private
//! paths and secrets. The written file is then read back and every entry searched again by the
//! kind it was added as ([`final_scan`]); a finding, or an entry of no known kind, deletes it.
//!
//! Nothing is written until the same session has been previewed (`dry_run`), so what is shared is
//! what was looked at.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use imperium_protocol::methods::{
    BUNDLE_CHUNK_BYTES, BUNDLE_FORMAT, BUNDLE_FORMAT_SIGNED, BundleEntry, BundleFile,
    BundleManifest, RedactionArtefact, RedactionOptions, SessionBundleParams,
    SessionBundleReadParams, SessionBundleReadResult, SessionBundleResult,
};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use sha2::{Digest as _, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::export::redaction::{self, FinalScan, RedactedSession, RedactionError, Revision};
use crate::signing::{SIGNATURE_FILE, Signer, SigningError};
use crate::state::DaemonState;
use exports::Exports;

mod artefacts;
mod exports;
pub(crate) mod import;
mod pack;
pub(crate) mod rewind;
#[cfg(test)]
mod tests;

/// How often bundles over a day old are looked for.
const SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);

/// How many previews are remembered, over every session.
const PREVIEWS: usize = 32;

/// The kinds of entry, which decide how the final scan reads each.
const TEXT: &str = "text";
const SIGNATURE: &str = "signature";
const BINARY: &str = "binary";
const PACK: &str = "pack";

const MANIFEST: &str = "manifest.json";

/// The entry that makes a bundle of the `since` form: it holds only the events after the first
/// `events` of the bundle whose hash is `base_sha256`.
pub(crate) const SINCE: &str = "since.json";

#[cfg(feature = "handover")]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Since {
    pub(crate) events: u64,
    pub(crate) base_sha256: String,
}

/// What a bundle and the folder of bundles may hold.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// All entries of one bundle together, before compression, checkpoint packs included: the
    /// importer holds a bundle to it.
    bundle_bytes: u64,
    /// The most a reader takes from a bundle that holds a pack; what the writer keeps to.
    pack_bundle_bytes: u64,
    bundle_entries: usize,
    /// An entry's size over its compressed size. A reader refuses more, as a ZIP bomb.
    ratio: u64,
    /// Everything in the folder.
    folder_bytes: u64,
    folder_files: usize,
    /// How long a bundle is kept.
    keep: Duration,
}

const LIMITS: Limits = Limits {
    bundle_bytes: 256 * 1024 * 1024,
    pack_bundle_bytes: 256 * 1024 * 1024,
    bundle_entries: 10_000,
    ratio: 100,
    folder_bytes: 4 * 1024 * 1024 * 1024,
    folder_files: 16,
    keep: Duration::from_secs(24 * 60 * 60),
};

/// Why there is no bundle. No message holds a secret that was found.
#[derive(Debug, thiserror::Error)]
pub(crate) enum BundleError {
    #[error(transparent)]
    Redaction(#[from] RedactionError),
    #[error("the checkpoints could not be packed: {0}")]
    Pack(String),
    #[error(transparent)]
    Signing(#[from] SigningError),
    #[error(
        "preview the session first (dry_run): it was not previewed with these choices, or it has changed since"
    )]
    NotPreviewed,
    #[error("the artefact {0} holds a secret, so no bundle with it is made: leave it out")]
    BinarySecret(String),
    #[error("{0} takes the bundle over its limit of {1} bytes before compression")]
    TooLarge(String, u64),
    #[error("the session has {0} files, and a bundle holds at most {1}")]
    TooManyEntries(usize, usize),
    #[error(
        "the folder of bundles is full ({files} files, {bytes} bytes; at most {max_files} files and {max_bytes} bytes): delete one with session.bundle_remove, or wait until it is a day old. It holds: {names}"
    )]
    FolderFull {
        files: usize,
        bytes: u64,
        max_files: usize,
        max_bytes: u64,
        names: String,
    },
    #[error(
        "the final check found a secret, or something it cannot read, in {0}: no bundle was made"
    )]
    FinalScan(String),
    #[error("{0} is of no kind the final check knows: no bundle was made")]
    UnknownKind(String),
    #[error("no bundle of this daemon's is called that (it may be over a day old)")]
    NoBundle,
    #[error("read 1 to {} bytes at a time", BUNDLE_CHUNK_BYTES)]
    ChunkSize,
    #[error("the bundle could not be written or read: {0}")]
    Io(#[from] std::io::Error),
    #[error("the bundle could not be written or read: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("the bundle could not be written: {0}")]
    Json(#[from] serde_json::Error),
}

/// What was looked at: the session, and the checkpoints chosen and recorded then.
type Previewed = (Revision, [u8; 32]);

/// The daemon's state for bundles.
#[derive(Debug, Default)]
pub(crate) struct Bundles {
    /// Held by whatever changes the folder of bundles, so two bundles cannot both take its last
    /// place.
    folder: Mutex<()>,
    /// What was previewed last, newest at the back.
    previews: Mutex<VecDeque<Previewed>>,
}

impl Bundles {
    fn folder(&self) -> MutexGuard<'_, ()> {
        self.folder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn previews(&self) -> MutexGuard<'_, VecDeque<Previewed>> {
        self.previews.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn note_preview(&self, revision: Previewed) {
        let mut previews = self.previews();
        previews.retain(|known| *known != revision);
        previews.push_back(revision);
        if previews.len() > PREVIEWS {
            previews.pop_front();
        }
    }
}

/// One file to put in a bundle.
struct Entry {
    name: String,
    /// `None` is a mistake of the builder's, which the final scan refuses.
    kind: Option<&'static str>,
    bytes: Vec<u8>,
    /// A checkpoint pack is read from its file instead of `bytes`.
    pack: Option<pack::PackFile>,
}

impl Entry {
    fn new(name: impl Into<String>, kind: &'static str, bytes: Vec<u8>) -> Self {
        Entry {
            name: name.into(),
            kind: Some(kind),
            bytes,
            pack: None,
        }
    }

    fn pack(file: pack::PackFile) -> Self {
        Entry {
            name: file.name.clone(),
            kind: Some(PACK),
            bytes: Vec::new(),
            pack: Some(file),
        }
    }

    fn size(&self) -> u64 {
        self.pack
            .as_ref()
            .map_or(self.bytes.len() as u64, |file| file.size)
    }

    fn sha256(&self) -> String {
        self.pack
            .as_ref()
            .map_or_else(|| sha256(&self.bytes), |file| file.sha256.clone())
    }
}

impl DaemonState {
    /// `session.bundle`. It reads the secret store and the session's files and compresses them, so
    /// call it off the async threads.
    pub(crate) fn bundle_session(
        &self,
        params: &SessionBundleParams,
    ) -> Result<SessionBundleResult, BundleError> {
        bundle(self, params, LIMITS, true)
    }

    /// [`Self::bundle_session`] with the text of a labelled conversation kept, for the hand-over
    /// of a session to the user's own other computer. No protocol method reaches it.
    #[cfg(feature = "handover")]
    pub(crate) fn bundle_whole(
        &self,
        params: &SessionBundleParams,
    ) -> Result<SessionBundleResult, BundleError> {
        bundle(self, params, LIMITS, false)
    }

    #[cfg(feature = "handover")]
    /// The `since` form of a bundle: what came after `base`. No preview is needed: the caller
    /// sends it back to the computer the base came from.
    pub(crate) fn bundle_since(&self, id: &str, base: &Since) -> Result<BundleFile, BundleError> {
        let options = RedactionOptions::default();
        let since = usize::try_from(base.events).unwrap_or(usize::MAX);
        let artefacts = artefacts::collect(self, id, &[], LIMITS.bundle_bytes)?;
        let (session, scan) = redaction::redact_since(self, id, artefacts, &options, false, since)?;
        let stem = crate::export::slug(&session.title, id);
        let created_at = redaction::summary_of(self, id).and_then(|summary| summary.created_at);
        let extra = Entry::new(SINCE, TEXT, serde_json::to_vec(base)?);
        let (_, entries) = entries(id, created_at, session, vec![extra], None)?;
        let _changing = self.bundles.folder();
        publish(&self.exports(LIMITS), &scan, &stem, &entries)
    }

    /// `session.bundle_read`.
    pub(crate) fn read_bundle(
        &self,
        params: &SessionBundleReadParams,
    ) -> Result<SessionBundleReadResult, BundleError> {
        self.exports(LIMITS)
            .read(&params.name, params.offset, params.len)
    }

    /// `session.bundle_remove`.
    pub(crate) fn remove_bundle(&self, name: &str) -> Result<(), BundleError> {
        let _changing = self.bundles.folder();
        self.exports(LIMITS).remove(name)
    }

    /// Deletes the bundles that are over a day old at `now`, and what a crash left half written.
    pub(crate) fn sweep_bundles(&self, now: SystemTime) -> std::io::Result<()> {
        let _changing = self.bundles.folder();
        self.exports(LIMITS).sweep(now)
    }

    fn exports(&self, limits: Limits) -> Exports {
        Exports::new(self.data_dir(), limits)
    }

    /// Deletes old bundles now and every hour, for as long as the daemon runs.
    pub fn start_bundle_sweep(self: &std::sync::Arc<Self>) {
        let daemon = std::sync::Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(state) = daemon.upgrade() {
                let swept =
                    tokio::task::spawn_blocking(move || state.sweep_bundles(SystemTime::now()));
                if let Ok(Err(error)) = swept.await {
                    tracing::warn!(%error, "could not delete old session bundles");
                }
                #[cfg(feature = "handover")]
                if let Some(state) = daemon.upgrade() {
                    let _ = tokio::task::spawn_blocking(move || state.sweep_handovers()).await;
                }
                tokio::time::sleep(SWEEP_EVERY).await;
            }
        });
    }
}

fn bundle(
    state: &DaemonState,
    params: &SessionBundleParams,
    limits: Limits,
    withhold_labelled: bool,
) -> Result<SessionBundleResult, BundleError> {
    let options = RedactionOptions {
        keep_personal: params.include_personal,
        keep_memories: params.include_memory,
        include_binary: params.include_binary.clone(),
        keep: params.keep.clone(),
    };
    let id = &params.session_id;
    let artefacts = artefacts::collect(state, id, &params.include_binary, limits.bundle_bytes)?;
    let (session, scan) = redaction::redact(state, id, artefacts, &options, params.dry_run)?;
    // Read once, so what is packed is what the preview is compared with.
    let checkpoints = match params.include_checkpoints {
        true => crate::checkpoints::recorded(state.data_dir(), id),
        false => Vec::new(),
    };
    let previewed = (session.revision, pack::digest(params, &checkpoints));
    let mut session = session;
    if withhold_labelled {
        withhold(&mut session);
    }
    if !params.dry_run {
        if !state.bundles.previews().contains(&previewed) {
            return Err(BundleError::NotPreviewed);
        }
        if let Some(name) = session.refused.first() {
            return Err(BundleError::BinarySecret(name.clone()));
        }
    }
    // Its files live until the bundle is written.
    let mut packed = match params.include_checkpoints {
        true => Some(pack::build(
            state,
            id,
            &checkpoints,
            &params.checkpoints,
            &scan,
        )?),
        false => None,
    };
    if params.dry_run {
        if let Some(packed) = &mut packed {
            session.report.artefacts.append(&mut packed.listing);
        }
        state.bundles.note_preview(previewed);
        return Ok(SessionBundleResult {
            report: session.report,
            file: None,
            manifest: None,
        });
    }
    let mut report = session.report.clone();
    let stem = crate::export::slug(&session.title, id);
    let created_at = redaction::summary_of(state, id).and_then(|summary| summary.created_at);
    let mut added = Vec::new();
    if let Some(packed) = &mut packed {
        added.push(Entry::new(pack::LISTING, TEXT, packed.manifest.clone()));
        added.extend(packed.files.drain(..).map(Entry::pack));
        report.artefacts.append(&mut packed.listing);
    }
    // Before anything is written: without a key there is no bundle at all.
    let signer = match params.sign {
        true => Some(Signer::load_or_make(state)?),
        false => None,
    };
    let (manifest, entries) = entries(id, created_at, session, added, signer.as_ref())?;
    let _changing = state.bundles.folder();
    let file = publish(&state.exports(limits), &scan, &stem, &entries)?;
    Ok(SessionBundleResult {
        report,
        file: Some(file),
        manifest: Some(manifest),
    })
}

/// Why a labelled conversation is not in a bundle.
const LABELLED: &str = "the conversation holds labelled (secret) text; declassify it to include it";

/// Leaves out the conversation and the subagents' state of a session whose journal holds labels
/// that were not lifted: both keep the labelled text the journal only has a digest of, which the
/// redaction pass does not recognise. The report says what is missing.
fn withhold(session: &mut RedactedSession) {
    let mut held = BTreeSet::new();
    for event in &session.events {
        match &event.event {
            SessionEvent::ConversationLabelled { labels, .. } if *labels != 0 => {
                held.insert(event.agent_id.as_str());
            }
            // Only the root's labels can be lifted; a subagent keeps what it inherited.
            SessionEvent::ConversationDeclassified {} => {
                held.remove(ROOT_AGENT);
            }
            _ => {}
        }
    }
    let root = held.contains(ROOT_AGENT);
    if held.is_empty() {
        return;
    }
    let mut left_out = Vec::new();
    // What the root read of a subagent is labelled in its own right.
    if root && session.conversation.take().is_some() {
        left_out.push("conversation.json".to_string());
    }
    if !session.agents.is_empty() {
        session.agents.clear();
        left_out.push("agents".to_string());
    }
    session
        .report
        .artefacts
        .extend(left_out.into_iter().map(|name| RedactionArtefact {
            name,
            binary: false,
            included: false,
            reason: Some(LABELLED.into()),
        }));
}

/// The files of the bundle, the manifest first.
fn entries(
    id: &str,
    created_at: Option<u64>,
    session: RedactedSession,
    added: Vec<Entry>,
    signer: Option<&Signer>,
) -> Result<(BundleManifest, Vec<Entry>), BundleError> {
    let binary: BTreeSet<&str> = session
        .report
        .artefacts
        .iter()
        .filter(|artefact| artefact.binary)
        .map(|artefact| artefact.name.as_str())
        .collect();
    let conversation = session
        .conversation
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
    let mut entries = vec![
        Entry::new("journal.jsonl", TEXT, lines(&session.events)?),
        Entry::new(
            "conversation.json",
            TEXT,
            serde_json::to_vec(&conversation)?,
        ),
        Entry::new("turns.jsonl", TEXT, lines(&session.turns)?),
    ];
    let mut names = BTreeSet::new();
    for (index, (name, agent)) in session.agents.iter().enumerate() {
        // A replacement may have left a name no file can have, or the same one twice.
        let lower = name.to_ascii_lowercase();
        let own = artefacts::portable(name) && !lower.starts_with("agent-");
        let name = if own && names.insert(lower) {
            name.clone()
        } else {
            format!("agent-{index}.json")
        };
        entries.push(Entry::new(
            format!("agents/{name}"),
            TEXT,
            serde_json::to_vec(agent)?,
        ));
    }
    for (name, bytes) in session.artefacts {
        let kind = if binary.contains(name.as_str()) {
            BINARY
        } else {
            TEXT
        };
        entries.push(Entry::new(format!("artefacts/{name}"), kind, bytes));
    }

    entries.extend(added);

    let mut redaction = session.report;
    // For the user's eyes only: they name the user's own secrets and quote the session.
    redaction.too_short.clear();
    redaction.spans.clear();
    let manifest = BundleManifest {
        format: match signer {
            Some(_) => BUNDLE_FORMAT_SIGNED,
            None => BUNDLE_FORMAT,
        }
        .into(),
        session_id: id.into(),
        title: session.title,
        created_at,
        bundled_at: imperium_api::time::unix_ms(),
        app_version: crate::BUILD_VERSION.into(),
        environment: session.environment,
        models: session.models,
        redaction,
        files: entries
            .iter()
            .map(|entry| BundleEntry {
                name: entry.name.clone(),
                size: entry.size(),
                sha256: entry.sha256(),
            })
            .collect(),
        signer: signer.map(Signer::public_key),
    };
    let written = serde_json::to_vec_pretty(&manifest)?;
    // The signature covers the manifest's exact bytes, which list every other file.
    if let Some(signer) = signer {
        entries.insert(
            0,
            Entry::new(SIGNATURE_FILE, SIGNATURE, signer.sign(&written)),
        );
    }
    entries.insert(0, Entry::new(MANIFEST, TEXT, written));
    Ok((manifest, entries))
}

/// One JSON document a line.
fn lines<T: serde::Serialize>(items: &[T]) -> Result<Vec<u8>, serde_json::Error> {
    let mut out = Vec::new();
    for item in items {
        serde_json::to_writer(&mut out, item)?;
        out.push(b'\n');
    }
    Ok(out)
}

/// Writes `entries` as a bundle called after `stem`, scans it and gives it its name. The caller
/// holds [`Bundles::folder`].
fn publish(
    exports: &Exports,
    scan: &FinalScan,
    stem: &str,
    entries: &[Entry],
) -> Result<BundleFile, BundleError> {
    exports.sweep(SystemTime::now())?;
    let size = entries.iter().map(Entry::size).sum();
    let limits = exports.limits();
    // Nothing is written that could not be read back ([`import`]).
    if size > limits.bundle_bytes && entries.iter().any(|entry| entry.pack.is_some()) {
        return Err(BundleError::TooLarge(
            "the session with these checkpoints (choose fewer of them)".into(),
            limits.bundle_bytes,
        ));
    }
    exports.admit(entries.len(), size, limits.bundle_bytes)?;
    let (temporary, name) = exports.start(stem)?;
    write_zip(temporary.path(), entries, &BTreeSet::new())?;
    let dense = over_ratio(temporary.path(), exports.limits().ratio)?;
    if !dense.is_empty() {
        write_zip(temporary.path(), entries, &dense)?;
    }
    final_scan(temporary.path(), entries, scan)?;
    exports.finish(temporary, name)
}

/// Writes the ZIP at `path`, a file that exists. The entries named in `stored` are not
/// compressed.
fn write_zip(path: &Path, entries: &[Entry], stored: &BTreeSet<String>) -> Result<(), BundleError> {
    let file = File::options().write(true).truncate(true).open(path)?;
    let mut zip = ZipWriter::new(std::io::BufWriter::new(file));
    for entry in entries {
        let method = if stored.contains(&entry.name) {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        let options = SimpleFileOptions::default().compression_method(method);
        zip.start_file(entry.name.as_str(), options)?;
        match &entry.pack {
            Some(file) => {
                std::io::copy(&mut File::open(&file.path)?, &mut zip)?;
            }
            None => zip.write_all(&entry.bytes)?,
        }
    }
    let mut writer = zip.finish()?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

/// The entries that shrank to less than one `ratio`th, which a reader takes for a ZIP bomb.
fn over_ratio(path: &Path, ratio: u64) -> Result<BTreeSet<String>, BundleError> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    let mut dense = BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        if entry.size() > entry.compressed_size().saturating_mul(ratio) {
            dense.insert(entry.name()?.into_owned());
        }
    }
    Ok(dense)
}

/// Reads the bundle at `path` back and searches every entry for secrets the way its kind asks,
/// whatever the redaction pass did. This table is closed: an entry of another kind, or one the
/// builder did not record, fails.
fn final_scan(path: &Path, entries: &[Entry], scan: &FinalScan) -> Result<(), BundleError> {
    let kinds: BTreeMap<&str, Option<&'static str>> = entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.kind))
        .collect();
    let mut archive = ZipArchive::new(File::open(path)?)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name()?.into_owned();
        // The name itself may be what holds the secret.
        let shown = || {
            if scan.text_holds_secret(name.as_bytes()) {
                "a file's name".to_string()
            } else {
                name.clone()
            }
        };
        let kind = kinds.get(name.as_str()).copied().flatten();
        let mut bytes = Vec::new();
        if kind != Some(PACK) {
            entry.read_to_end(&mut bytes)?;
        }
        let fails = match kind {
            Some(TEXT) => scan.text_holds_secret(&bytes),
            Some(SIGNATURE) => bytes.len() != 64,
            Some(BINARY) => scan.bytes_hold_secret(&bytes),
            Some(PACK) => {
                let packed = entries
                    .iter()
                    .find(|known| known.name == name)
                    .and_then(|known| known.pack.as_ref());
                packed.is_none_or(|packed| pack::holds_secret(packed, &mut entry, scan))
            }
            _ => return Err(BundleError::UnknownKind(shown())),
        };
        if fails {
            return Err(BundleError::FinalScan(shown()));
        }
    }
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    imperium_api::encoding::hex(&Sha256::digest(bytes))
}
