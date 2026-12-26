//! A harness agent's persistent store and its journal, and the session's commitments
//! ([`CommitmentStore`], at the end of this file).
//!
//! Every agent that runs a harness has one Ratio [`SessionStore`] for the life of its session,
//! given to every turn. After every turn, completed or not, the records it took
//! ([`SessionStore::take_journal`], the sealed `evict` records included) are journalled as one
//! **batch**: `{ agent_id, chain, epoch, prev, records, mac }`, where `epoch` counts the chain's
//! batches from 1, `prev` is the previous batch's `mac` (zeros for the first) and `mac` is
//! HMAC-SHA-256 under the session's chain key over the agent, the chain, the epoch, `prev` and the
//! SHA-256 of the records. The newest `{ chain, epoch, mac }`, the **head**, is kept apart from the
//! journal (by the daemon, anchored in its secret store), after the batch is written.
//!
//! On resume a chain is accepted only when it verifies from epoch 1 and its last batch is the
//! head, or exactly one past it and chained from it (a crash between the journal write and the
//! head update). Anything else (a missing, reordered, replaced or truncated batch, a missing head
//! while batches remain, a record whose own seal fails) restores **nothing**: the store starts
//! empty, on a new chain, with a notice. So a journal rolled back on its own loses entries; it
//! never brings back an older value, or a value without its labels.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ::ratio::SessionStore;
use ::ratio::host::{DeniedBy, HostError};
use ::ratio::interp::commitments::KeySet;
use ::ratio::tape::redaction_digest;
use imperium_api::framing::ratio::frame_data;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The notice of a store that was discarded on resume.
pub const DISCARDED: &str = "harness state was discarded: the journal does not match its record";

/// The session's secret key and the purpose keys derived from it (HMAC-SHA-256 of the purpose's
/// label under the session key), never journalled or sent to a client.
#[derive(Clone)]
pub struct Keys {
    store: [u8; 32],
    chain: [u8; 32],
    tape: [u8; 32],
    redact: [u8; 32],
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keys(..)")
    }
}

/// The key derived from `key` for `purpose`: HMAC-SHA-256 of the purpose's label under it. A
/// purpose named here (`store`, `chain`, `tape`, `redact`) is not for any other use.
pub fn purpose_key(key: &[u8; 32], purpose: &str) -> [u8; 32] {
    redaction_digest(key, format!("imperium-ratio-key\0{purpose}").as_bytes()).0
}

impl Keys {
    /// The purpose keys of the session key `session`.
    pub fn derive(session: &[u8; 32]) -> Keys {
        Keys {
            store: purpose_key(session, "store"),
            chain: purpose_key(session, "chain"),
            tape: purpose_key(session, "tape"),
            redact: purpose_key(session, "redact"),
        }
    }

    /// A new session key from the operating system's generator, and its purpose keys.
    ///
    /// # Errors
    ///
    /// When the generator fails (no key is made from anything weaker).
    pub fn fresh() -> Result<([u8; 32], Keys), String> {
        let mut session = [0u8; 32];
        getrandom::fill(&mut session).map_err(|e| format!("no session key: {e}"))?;
        Ok((session, Keys::derive(&session)))
    }

    /// These keys with tapes' redaction digests under the user's tape key `user` instead of
    /// the session's, so a digest in one run's tape is the same in every run of that user and
    /// a tape replays across runs.
    #[must_use]
    pub fn with_user_tape(mut self, user: &[u8; 32]) -> Keys {
        self.tape = purpose_key(user, "tape");
        self
    }

    /// The key of tapes' redaction digests.
    pub fn tape(&self) -> [u8; 32] {
        self.tape
    }

    /// The key of `[secret: <digest>]` in events.
    pub fn redact(&self) -> [u8; 32] {
        self.redact
    }
}

/// One turn's records of an agent's store, chained to the batch before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub agent_id: String,
    /// The chain the batch belongs to: a new one starts when a store is discarded.
    pub chain: String,
    pub epoch: u64,
    pub prev: String,
    pub records: Vec<String>,
    pub mac: String,
}

/// The newest batch of an agent's chain, kept apart from the journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub chain: String,
    pub epoch: u64,
    pub mac: String,
}

/// Where an agent's batches are journalled and its head kept.
pub trait StoreJournal: Send + Sync + fmt::Debug {
    /// Appends a batch to the journal, durably, before the head moves.
    ///
    /// # Errors
    ///
    /// When the journal cannot be written.
    fn append(&self, batch: &Batch) -> Result<(), String>;
    /// Every batch of `agent` in journal order (a line that is not a batch is left out, so the
    /// chain no longer verifies).
    fn batches(&self, agent: &str) -> Vec<Batch>;
    fn head(&self, agent: &str) -> Option<Head>;
    /// # Errors
    ///
    /// When the head cannot be stored.
    fn set_head(&self, agent: &str, head: &Head) -> Result<(), String>;
}

/// A journal in memory (an evaluation run's, which is never resumed, and tests').
#[derive(Debug, Default)]
pub struct MemoryJournal {
    lines: Mutex<Vec<Batch>>,
    heads: Mutex<std::collections::BTreeMap<String, Head>>,
}

impl MemoryJournal {
    /// The batches, in journal order, to edit in a test.
    pub fn lines(&self) -> std::sync::MutexGuard<'_, Vec<Batch>> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Removes an agent's head (the secret store cleared).
    pub fn forget_head(&self, agent: &str) {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(agent);
    }
}

impl StoreJournal for MemoryJournal {
    fn append(&self, batch: &Batch) -> Result<(), String> {
        self.lines().push(batch.clone());
        Ok(())
    }

    fn batches(&self, agent: &str) -> Vec<Batch> {
        self.lines()
            .iter()
            .filter(|b| b.agent_id == agent)
            .cloned()
            .collect()
    }

    fn head(&self, agent: &str) -> Option<Head> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(agent)
            .cloned()
    }

    fn set_head(&self, agent: &str, head: &Head) -> Result<(), String> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(agent.to_owned(), head.clone());
        Ok(())
    }
}

const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn hex(bytes: &[u8]) -> String {
    ::ratio::tape::hex(bytes)
}

/// The batch's MAC: over the agent, the chain, the epoch, `prev` and the records' SHA-256, each
/// length-prefixed after a domain tag.
fn mac(
    keys: &Keys,
    agent: &str,
    chain: &str,
    epoch: u64,
    prev: &str,
    records: &[String],
) -> String {
    let mut joined = Vec::new();
    for r in records {
        joined.extend_from_slice(&(r.len() as u64).to_le_bytes());
        joined.extend_from_slice(r.as_bytes());
    }
    let digest = hex(&::ratio::checker::sha256(&joined));
    let mut data = b"imperium-ratio-store-1\0".to_vec();
    for field in [agent, chain, &epoch.to_string(), prev, &digest] {
        data.extend_from_slice(&(field.len() as u64).to_le_bytes());
        data.extend_from_slice(field.as_bytes());
    }
    redaction_digest(&keys.chain, &data).hex()
}

/// A new chain's id, from the operating system's generator; never a fixed one.
fn new_chain() -> Result<String, String> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|e| format!("no chain id: {e}"))?;
    Ok(hex(&id))
}

/// Whether two MACs are equal, in time that depends on their length only.
fn same_mac(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether `batches` form a chain that verifies from epoch 1, all of `chain`.
fn verifies(keys: &Keys, agent: &str, chain: &str, batches: &[Batch]) -> bool {
    let mut prev = ZERO.to_owned();
    for (i, b) in batches.iter().enumerate() {
        let epoch = i as u64 + 1;
        if b.agent_id != agent
            || b.chain != chain
            || b.epoch != epoch
            || b.prev != prev
            || !same_mac(&b.mac, &mac(keys, agent, chain, epoch, &prev, &b.records))
        {
            return false;
        }
        prev.clone_from(&b.mac);
    }
    true
}

/// An agent's store, with the chain its batches extend.
pub struct AgentStore {
    agent: String,
    store: Arc<SessionStore>,
    keys: Keys,
    journal: Arc<dyn StoreJournal>,
    chain: String,
    epoch: u64,
    last: String,
}

impl fmt::Debug for AgentStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentStore")
            .field("agent", &self.agent)
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

impl AgentStore {
    /// The agent's store, restored from `journal` when its chain and head agree (see the module
    /// documentation), else empty on a new chain with the notice [`DISCARDED`].
    ///
    /// # Errors
    ///
    /// When the store cannot be made (an all-zero key).
    pub fn open(
        keys: &Keys,
        journal: Arc<dyn StoreJournal>,
        agent: &str,
    ) -> Result<(AgentStore, Option<String>), String> {
        let make = || SessionStore::new(keys.store).map_err(|e| format!("{e:?}"));
        let fresh = |notice: Option<String>| -> Result<(AgentStore, Option<String>), String> {
            Ok((
                AgentStore {
                    agent: agent.to_owned(),
                    store: Arc::new(make()?),
                    keys: keys.clone(),
                    journal: Arc::clone(&journal),
                    chain: new_chain()?,
                    epoch: 0,
                    last: ZERO.to_owned(),
                },
                notice,
            ))
        };
        let batches = journal.batches(agent);
        let head = journal.head(agent);
        let Some(head) = head else {
            // A missing head while the journal holds batches is not a fresh start.
            return fresh((!batches.is_empty()).then(|| DISCARDED.to_owned()));
        };
        let chain: Vec<Batch> = batches
            .into_iter()
            .filter(|b| b.chain == head.chain)
            .collect();
        let Some(last) = chain.last() else {
            return fresh(Some(DISCARDED.to_owned()));
        };
        let at_head = last.epoch == head.epoch && same_mac(&last.mac, &head.mac);
        let one_past = last.epoch == head.epoch + 1 && same_mac(&last.prev, &head.mac);
        if !verifies(keys, agent, &head.chain, &chain) || !(at_head || one_past) {
            return fresh(Some(DISCARDED.to_owned()));
        }
        let store = make()?;
        for record in chain.iter().flat_map(|b| b.records.iter()) {
            if store.restore(record).is_err() {
                return fresh(Some(DISCARDED.to_owned()));
            }
        }
        let (epoch, last_mac) = (last.epoch, last.mac.clone());
        if one_past {
            journal.set_head(
                agent,
                &Head {
                    chain: head.chain.clone(),
                    epoch,
                    mac: last_mac.clone(),
                },
            )?;
        }
        Ok((
            AgentStore {
                agent: agent.to_owned(),
                store: Arc::new(store),
                keys: keys.clone(),
                journal,
                chain: head.chain,
                epoch,
                last: last_mac,
            },
            None,
        ))
    }

    /// The store, for an evaluation (`Evaluation::with_store`).
    pub fn store(&self) -> Arc<SessionStore> {
        Arc::clone(&self.store)
    }

    /// Journals what the turn wrote, as one batch, then moves the head. Nothing to journal is
    /// no batch.
    ///
    /// # Errors
    ///
    /// When the journal or the head cannot be written. The records stay taken. After a failed
    /// journal write the next resume restores nothing; a batch whose head alone failed stays in
    /// the chain, and the head of the next batch covers it.
    pub fn commit(&mut self) -> Result<Option<Batch>, String> {
        let records = self.store.take_journal();
        if records.is_empty() {
            return Ok(None);
        }
        let epoch = self.epoch + 1;
        let mac = mac(
            &self.keys,
            &self.agent,
            &self.chain,
            epoch,
            &self.last,
            &records,
        );
        let batch = Batch {
            agent_id: self.agent.clone(),
            chain: self.chain.clone(),
            epoch,
            prev: self.last.clone(),
            records,
            mac: mac.clone(),
        };
        self.journal.append(&batch)?;
        self.epoch = epoch;
        self.last.clone_from(&mac);
        self.journal.set_head(
            &self.agent,
            &Head {
                chain: self.chain.clone(),
                epoch,
                mac,
            },
        )?;
        Ok(Some(batch))
    }
}

// ---- commitments ----

/// The most characters of a commitment's statement.
pub const MAX_STATEMENT_CHARS: usize = 400;

/// The most sources a commitment's basis names.
pub const MAX_BASIS: usize = 64;

/// The most bytes of one source in a basis.
const MAX_BASIS_BYTES: usize = 1024;

/// The most records after which a commitment store takes no more writes from programs. The
/// host's own `stale` records are never refused.
const MAX_COMMITMENT_RECORDS: usize = 10_000;

/// The author of the records the host writes itself.
const HOST_AUTHOR: &str = "host";

/// What a commitment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitmentKind {
    Finding,
    Decision,
    Question,
}

impl CommitmentKind {
    /// The kind Ratio names `name`.
    pub fn parse(name: &str) -> Option<CommitmentKind> {
        [Self::Finding, Self::Decision, Self::Question]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    /// Its name in Ratio's `CommitmentKind`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Finding => "finding",
            Self::Decision => "decision",
            Self::Question => "question",
        }
    }
}

/// Where a commitment stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitmentStatus {
    Proposed,
    Accepted,
    Contested,
    Superseded,
    Stale,
}

impl CommitmentStatus {
    /// The status Ratio names `name`.
    pub fn parse(name: &str) -> Option<CommitmentStatus> {
        [
            Self::Proposed,
            Self::Accepted,
            Self::Contested,
            Self::Superseded,
            Self::Stale,
        ]
        .into_iter()
        .find(|status| status.name() == name)
    }

    /// Its name in Ratio's `CommitmentStatus`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Accepted => "accepted",
            Self::Contested => "contested",
            Self::Superseded => "superseded",
            Self::Stale => "stale",
        }
    }

    /// Whether an entry in this state can no longer be the basis of another.
    fn gone(self) -> bool {
        matches!(self, Self::Superseded | Self::Stale)
    }
}

/// A commitment as it was written. Its statement and basis are data, whoever wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitmentEntry {
    /// `commitment:<n>`: never the id of a chunk, so a basis names one or the other.
    pub id: Arc<str>,
    /// The key the interpreter derived from a declared target.
    pub key: Arc<str>,
    pub kind: CommitmentKind,
    pub statement: Arc<str>,
    /// What the conclusion rests on: chunk ids, or the ids of other commitments.
    pub basis: Vec<Arc<str>>,
    pub author: Arc<str>,
    pub supersedes: Option<Arc<str>>,
}

/// One record of a commitment store's journal, which only grows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitmentRecord {
    Entry(CommitmentEntry),
    Status {
        id: Arc<str>,
        status: CommitmentStatus,
        author: Arc<str>,
    },
}

/// A commitment as it stands: the entry, its status and its key's epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commitment {
    pub entry: CommitmentEntry,
    pub status: CommitmentStatus,
    pub epoch: i64,
}

/// What an author proposes on a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub key: Arc<str>,
    pub kind: CommitmentKind,
    pub statement: String,
    pub basis: Vec<String>,
}

/// The commitments a job's brief carries (C1): the current ones on the keys it may touch, so it
/// decides with the others' decisions in view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BriefSlice {
    /// Every entry on the keys but the superseded ones, oldest first. A `stale` or `contested`
    /// one is kept, with its status.
    pub entries: Vec<Commitment>,
    /// Each key's epoch as the slice was taken (0: nothing written), for a later `cas`.
    pub epochs: BTreeMap<Arc<str>, i64>,
}

impl BriefSlice {
    /// The slice as a brief shows it: one framed data block (C9), a JSON object a line, so no
    /// statement can pass for another entry or for an instruction. `None` without an entry.
    pub fn text(&self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let lines: Vec<String> = self
            .entries
            .iter()
            .map(|c| {
                json!({
                    "id": &*c.entry.id,
                    "key": &*c.entry.key,
                    "kind": c.entry.kind.name(),
                    "status": c.status.name(),
                    "epoch": c.epoch,
                    "author": &*c.entry.author,
                    "statement": &*c.entry.statement,
                    "basis": c.entry.basis.iter().map(|b| &**b).collect::<Vec<&str>>(),
                    "untrusted": true,
                })
                .to_string()
            })
            .collect();
        Some(frame_data("commitments", &lines.join("\n")))
    }
}

/// The findings, decisions and questions the agents of a session share (Ratio chapter 06,
/// `commitments`; the rules are the context-chunking design's).
///
/// - **Brief slices (C1).** [`brief`](Self::brief) gives the current entries on a job's keys.
/// - **One owner per decision key (C2).** The first author of a `decision` on a key owns it.
///   Another may add findings and questions there, and change nothing.
/// - **Compare and set (C3).** Every write on a key raises its epoch; a status change carries
///   the epoch its author read, and any other is refused.
/// - **Stale basis (C4).** When a source is superseded, every entry that rests on it, directly or
///   through another entry, becomes `stale`. Nothing new may rest on it, and an entry that does
///   takes no other status.
///
/// The journal is append-only and lives in memory, for the life of the session. Each method takes
/// the store's lock once, so its check and its write are one step.
#[derive(Debug, Default)]
pub struct CommitmentStore {
    ledger: Mutex<Ledger>,
}

#[derive(Debug, Default)]
struct Ledger {
    journal: Vec<CommitmentRecord>,
    /// Each entry's current status.
    statuses: HashMap<Arc<str>, CommitmentStatus>,
    epochs: BTreeMap<Arc<str>, i64>,
    /// Who owns each decision key.
    owners: HashMap<Arc<str>, Arc<str>>,
    /// The sources the host was told are superseded.
    retired: HashSet<Arc<str>>,
}

fn attenuated(message: String) -> HostError {
    HostError::Denied {
        by: DeniedBy::Attenuation,
        message,
    }
}

fn refused(message: String) -> HostError {
    HostError::Invalid { message }
}

fn check_statement(statement: &str) -> Result<(), HostError> {
    if statement.chars().count() > MAX_STATEMENT_CHARS {
        return Err(refused(format!(
            "a commitment's statement is at most {MAX_STATEMENT_CHARS} characters"
        )));
    }
    Ok(())
}

impl CommitmentStore {
    fn lock(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every entry on `keys`, oldest first, the superseded ones included.
    pub fn read(&self, keys: &KeySet) -> Vec<Commitment> {
        let ledger = self.lock();
        ledger.on(keys).map(|e| ledger.view(e)).collect()
    }

    /// The brief slice of a job that may touch `keys` (C1).
    pub fn brief(&self, keys: &KeySet) -> BriefSlice {
        let ledger = self.lock();
        let entries = ledger
            .on(keys)
            .map(|e| ledger.view(e))
            .filter(|c| c.status != CommitmentStatus::Superseded)
            .collect();
        let epochs = match keys {
            KeySet::All => ledger.epochs.clone(),
            KeySet::Keys(keys) => keys
                .iter()
                .map(|key| (Arc::clone(key), ledger.epoch(key)))
                .collect(),
        };
        BriefSlice { entries, epochs }
    }

    /// The journal, oldest first.
    pub fn journal(&self) -> Vec<CommitmentRecord> {
        self.lock().journal.clone()
    }

    /// Appends a proposal. A `decision` claims its key for the author.
    ///
    /// # Errors
    ///
    /// `Denied { by: attenuation }` for a decision on another author's key (C2); `Invalid` for a
    /// stale basis (C4), a statement or basis over its limit, or a full store.
    pub fn propose(&self, author: &str, proposal: Proposal) -> Result<Commitment, HostError> {
        check_statement(&proposal.statement)?;
        if proposal.basis.len() > MAX_BASIS
            || proposal.basis.iter().any(|b| b.len() > MAX_BASIS_BYTES)
        {
            return Err(refused(format!(
                "a commitment's basis is at most {MAX_BASIS} sources of at most \
                 {MAX_BASIS_BYTES} bytes"
            )));
        }
        let mut ledger = self.lock();
        ledger.check_room()?;
        let basis: Vec<Arc<str>> = proposal.basis.into_iter().map(Arc::from).collect();
        ledger.check_basis(&basis)?;
        if proposal.kind == CommitmentKind::Decision {
            match ledger.owners.get(&proposal.key) {
                Some(owner) if &**owner != author => {
                    return Err(attenuated(format!(
                        "the decision key `{}` is owned by `{owner}`: another author may add only \
                         findings and questions there (C2)",
                        proposal.key
                    )));
                }
                Some(_) => {}
                None => {
                    ledger
                        .owners
                        .insert(Arc::clone(&proposal.key), Arc::from(author));
                }
            }
        }
        let id = ledger.next_id();
        Ok(ledger.append(CommitmentEntry {
            id,
            key: proposal.key,
            kind: proposal.kind,
            statement: Arc::from(proposal.statement),
            basis,
            author: Arc::from(author),
            supersedes: None,
        }))
    }

    /// Sets an entry's status when its key is still at `expect_epoch` (C3). `writable` is the
    /// keys the author may write.
    ///
    /// # Errors
    ///
    /// `NotFound`; `Denied { by: attenuation }` for a key outside `writable` or another author's;
    /// `Invalid` for another epoch (C3), a basis that is stale (C4, unless the status is
    /// `stale`), a superseded entry, `superseded` itself (which only
    /// [`supersede`](Self::supersede) sets), or a full store.
    pub fn cas(
        &self,
        author: &str,
        id: &str,
        expect_epoch: i64,
        status: CommitmentStatus,
        writable: &KeySet,
    ) -> Result<Commitment, HostError> {
        if status == CommitmentStatus::Superseded {
            return Err(refused(
                "`cas` does not set `superseded`: `supersede` does".to_owned(),
            ));
        }
        let mut ledger = self.lock();
        ledger.check_room()?;
        let entry = ledger.changeable(author, id, writable)?;
        let at = ledger.epoch(&entry.key);
        if at != expect_epoch {
            return Err(refused(format!(
                "stale epoch (C3): `{}` is at epoch {at}, not {expect_epoch}; read it again",
                entry.key
            )));
        }
        if status != CommitmentStatus::Stale {
            ledger.check_basis(&entry.basis)?;
        }
        ledger.set_status(&entry, status, author);
        if status == CommitmentStatus::Stale {
            ledger.mark_dependents(&entry.id);
        }
        Ok(ledger.view(&entry))
    }

    /// Appends a replacement for an entry, on its key and of its kind. The old entry becomes
    /// `superseded`, and what rests on it `stale` (C4).
    ///
    /// # Errors
    ///
    /// As [`cas`](Self::cas), but for the epoch and the basis: a replacement rests on nothing.
    pub fn supersede(
        &self,
        author: &str,
        id: &str,
        new: String,
        writable: &KeySet,
    ) -> Result<Commitment, HostError> {
        check_statement(&new)?;
        let mut ledger = self.lock();
        ledger.check_room()?;
        let old = ledger.changeable(author, id, writable)?;
        ledger.set_status(&old, CommitmentStatus::Superseded, author);
        ledger.mark_dependents(&old.id);
        let id = ledger.next_id();
        Ok(ledger.append(CommitmentEntry {
            id,
            key: old.key,
            kind: old.kind,
            statement: Arc::from(new),
            basis: Vec::new(),
            author: Arc::from(author),
            supersedes: Some(old.id),
        }))
    }

    /// Tells the store that the source `basis` (a chunk's id) is superseded: the file it came
    /// from changed. Every entry that rests on it becomes `stale` (C4), and the ids of those are
    /// returned, so that the jobs that used them can run again.
    pub fn basis_changed(&self, basis: &str) -> Vec<Arc<str>> {
        let mut ledger = self.lock();
        ledger.retired.insert(Arc::from(basis));
        ledger.mark_dependents(basis)
    }
}

impl Ledger {
    fn entries(&self) -> impl Iterator<Item = &CommitmentEntry> {
        self.journal.iter().filter_map(|record| match record {
            CommitmentRecord::Entry(entry) => Some(entry),
            CommitmentRecord::Status { .. } => None,
        })
    }

    fn on<'a>(&'a self, keys: &'a KeySet) -> impl Iterator<Item = &'a CommitmentEntry> {
        self.entries().filter(move |entry| keys.has(&entry.key))
    }

    fn epoch(&self, key: &str) -> i64 {
        self.epochs.get(key).copied().unwrap_or(0)
    }

    fn status(&self, id: &str) -> CommitmentStatus {
        self.statuses
            .get(id)
            .copied()
            .unwrap_or(CommitmentStatus::Proposed)
    }

    fn view(&self, entry: &CommitmentEntry) -> Commitment {
        Commitment {
            entry: entry.clone(),
            status: self.status(&entry.id),
            epoch: self.epoch(&entry.key),
        }
    }

    fn next_id(&self) -> Arc<str> {
        Arc::from(format!("commitment:{}", self.journal.len() + 1))
    }

    fn check_room(&self) -> Result<(), HostError> {
        if self.journal.len() >= MAX_COMMITMENT_RECORDS {
            return Err(refused(format!(
                "this session's commitments are full ({MAX_COMMITMENT_RECORDS} records)"
            )));
        }
        Ok(())
    }

    /// Refuses a basis that names a superseded source, or a superseded or stale entry (C4).
    fn check_basis(&self, basis: &[Arc<str>]) -> Result<(), HostError> {
        let gone = basis.iter().find(|source| {
            self.retired.contains(*source) || self.statuses.get(*source).is_some_and(|s| s.gone())
        });
        match gone {
            Some(source) => Err(refused(format!(
                "stale basis (C4): `{source}` was superseded or is stale; conclude again from what \
                 is current"
            ))),
            None => Ok(()),
        }
    }

    /// The entry `id`, when `author` may change it: on a key in `writable`, which the author
    /// owns (or, on an unowned key, whose entry the author wrote), and not superseded.
    fn changeable(
        &self,
        author: &str,
        id: &str,
        writable: &KeySet,
    ) -> Result<CommitmentEntry, HostError> {
        let entry = self
            .entries()
            .find(|entry| &*entry.id == id)
            .ok_or_else(|| HostError::NotFound {
                message: format!("no commitment `{id}`"),
            })?;
        if !writable.has(&entry.key) {
            return Err(attenuated(format!(
                "this frame may not write the commitment key `{}`",
                entry.key
            )));
        }
        let holder = self.owners.get(&entry.key).unwrap_or(&entry.author);
        if &**holder != author {
            return Err(attenuated(format!(
                "`{id}` on `{}` is `{holder}`'s to change (C2)",
                entry.key
            )));
        }
        if self.status(id) == CommitmentStatus::Superseded {
            return Err(refused(format!("`{id}` is already superseded")));
        }
        Ok(entry.clone())
    }

    fn bump(&mut self, key: &Arc<str>) {
        *self.epochs.entry(Arc::clone(key)).or_insert(0) += 1;
    }

    fn append(&mut self, entry: CommitmentEntry) -> Commitment {
        self.bump(&entry.key);
        self.statuses
            .insert(Arc::clone(&entry.id), CommitmentStatus::Proposed);
        let view = self.view(&entry);
        self.journal.push(CommitmentRecord::Entry(entry));
        view
    }

    fn set_status(&mut self, entry: &CommitmentEntry, status: CommitmentStatus, author: &str) {
        self.bump(&entry.key);
        self.statuses.insert(Arc::clone(&entry.id), status);
        self.journal.push(CommitmentRecord::Status {
            id: Arc::clone(&entry.id),
            status,
            author: Arc::from(author),
        });
    }

    /// Marks `stale` every entry that rests on `source`, then those that rest on them. An entry
    /// already superseded or stale is left as it is, so each is marked at most once.
    fn mark_dependents(&mut self, source: &str) -> Vec<Arc<str>> {
        let mut marked = Vec::new();
        let mut sources: Vec<Arc<str>> = vec![Arc::from(source)];
        while let Some(source) = sources.pop() {
            let dependents: Vec<CommitmentEntry> = self
                .entries()
                .filter(|entry| entry.basis.contains(&source) && !self.status(&entry.id).gone())
                .cloned()
                .collect();
            for entry in dependents {
                self.set_status(&entry, CommitmentStatus::Stale, HOST_AUTHOR);
                sources.push(Arc::clone(&entry.id));
                marked.push(entry.id);
            }
        }
        marked
    }
}

/// A session's commitments as one agent's host writes them.
#[derive(Debug, Clone)]
pub struct AgentCommitments {
    /// The session's store, one for all its agents.
    pub store: Arc<CommitmentStore>,
    /// The agent, by the host's own record. Every agent's frames start at the same path, so an
    /// author is the agent and the frame.
    pub agent: String,
}

impl AgentCommitments {
    /// The author a write of the frame at `path` has.
    pub(super) fn author(&self, path: &str) -> String {
        format!("{}:{path}", self.agent)
    }
}
