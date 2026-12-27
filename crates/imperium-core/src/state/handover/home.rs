//! The home side of a hand-over: the daemon that owns the session drives the other computer
//! with the far-side calls. Only the user starts one (the gate is in `rpc/handover.rs`).
//!
//! The record decides: it is stored as `away` before the far side is told to run the session,
//! so a crash at any step leaves at most one owner. What comes back is untrusted: home's
//! journal is only appended to, and only with events of the conversation.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use imperium_client::{Client, SpkiPin};
use imperium_config::SecretName;
use imperium_protocol::methods::{
    HANDOVER_PIECE_BYTES, HandoverActivate, HandoverCancel, HandoverFreeze, HandoverHello,
    HandoverParams, HandoverPeerParams, HandoverPreview, HandoverPut, HandoverPutParams,
    HandoverRead, HandoverReadParams, HandoverRelease, HandoverState, HandoverStateCall,
    HandoverStatusResult, HandoverUnreturned, Method, Peer,
};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::far::say;
use super::*;
use crate::bundle::{Since, import};
use crate::handover::{Ended, Epoch, Far, Home, HomeSide, Status, VERSION};
use crate::wire_snapshot::Snapshot;

/// How long one call to the other computer may take.
const CALL_LIMIT: Duration = Duration::from_secs(600);
/// The most bytes fetched back.
const MOST_BYTES: u64 = 1 << 30;

/// The kinds of fetched events that replay may act on. Nothing that changes a model, a
/// permission, a queue or a label's removal comes home.
const RETURNED_KINDS: &[&str] = &[
    "turn_started",
    "text_delta",
    "thinking_delta",
    "thinking_finished",
    "tool_started",
    "tool_finished",
    "model_call_completed",
    "plan_updated",
    "task_spawned",
    "task_finished",
    "turn_completed",
    "turn_failed",
    "notice",
    "compaction_started",
    "context_compacted",
    "conversation_labelled",
    "questions_asked",
    "questions_answered",
    "question_asked",
    "question_answered",
];

/// One hand-over call at a time for each session.
struct Busy(String);

fn busy_set() -> std::sync::MutexGuard<'static, HashSet<String>> {
    static BUSY: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    BUSY.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

impl Busy {
    fn take(id: &str) -> Result<Busy, String> {
        if busy_set().insert(id.to_string()) {
            Ok(Busy(id.to_string()))
        } else {
            Err("a hand-over of this session is already under way".into())
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        busy_set().remove(&self.0);
    }
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| format!("the hand-over stopped: {error}"))?
}

async fn ask<M: Method>(client: &mut Client, params: M::Params) -> Result<M::Result, String> {
    tokio::time::timeout(CALL_LIMIT, client.call::<M>(params))
        .await
        .map_err(|_| "the other computer did not answer in time".to_string())?
        .map_err(|error| format!("the other computer: {error}"))
}

fn about(id: &str, epoch: Epoch) -> HandoverPeerParams {
    HandoverPeerParams {
        session_id: id.to_string(),
        epoch: epoch.0,
    }
}

fn far_status(answer: &HandoverStatusResult, epoch: Epoch) -> Option<Status> {
    let far = match answer.state {
        HandoverState::Receiving => Far::Staged,
        HandoverState::Active => Far::Active,
        HandoverState::Frozen => Far::Frozen,
        _ => return None,
    };
    Some(Status { far, epoch })
}

/// What the far side gives back, whole: the conversation, or with `files` the changed files.
async fn fetch(
    client: &mut Client,
    id: &str,
    epoch: Epoch,
    files: bool,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    loop {
        let answer = ask::<HandoverRead>(
            client,
            HandoverReadParams {
                session_id: id.to_string(),
                epoch: epoch.0,
                offset: bytes.len() as u64,
                files,
            },
        )
        .await?;
        let piece = base64::engine::general_purpose::STANDARD
            .decode(&answer.data)
            .map_err(|_| "a piece is not base64".to_string())?;
        let size = answer.size;
        if size > MOST_BYTES || (piece.is_empty() && (bytes.len() as u64) < size) {
            return Err("what came back is too large or cut off".into());
        }
        bytes.extend(piece);
        if bytes.len() as u64 >= size {
            break;
        }
    }
    Ok(bytes)
}

struct FilesPlan {
    line: String,
    taken: Option<(Snapshot, PathBuf)>,
}

fn lines_of(bytes: Option<&Vec<u8>>) -> Vec<Value> {
    bytes.map_or_else(Vec::new, |bytes| {
        String::from_utf8_lossy(bytes)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    })
}

fn array_of(bytes: Option<&Vec<u8>>) -> Option<Vec<Value>> {
    serde_json::from_slice(bytes?).ok()
}

/// The fetched events to append: allowed kinds only, each marked with where it came from, and
/// none that an earlier, interrupted merge already appended, under this epoch or, from the
/// same sent history (`base`), under an earlier one.
fn to_append(have: &[Value], far: &[Value], sent: usize, epoch: Epoch) -> Vec<Value> {
    let base = crate::eval::suite::sha256(
        far.iter()
            .take(sent)
            .map(|line| format!("{line}\n"))
            .collect::<String>()
            .as_bytes(),
    );
    let done: HashSet<u64> = have
        .iter()
        .filter(|line| {
            line["handover"]["epoch"] == epoch.0 || line["handover"]["base"] == base.as_str()
        })
        .filter_map(|line| line["handover"]["index"].as_u64())
        .collect();
    far.iter()
        .enumerate()
        .skip(sent)
        .filter(|(index, _)| !done.contains(&(*index as u64)))
        .filter(|(_, line)| {
            line["event"]["type"]
                .as_str()
                .is_some_and(|kind| RETURNED_KINDS.contains(&kind))
        })
        .map(|(index, line)| {
            let mut line = line.clone();
            crate::state::fork_import::unlink_attachments(&mut line);
            line["handover"] = serde_json::json!({"epoch": epoch.0, "index": index, "base": base});
            line
        })
        .collect()
}

/// Whether the far side compacted its conversation after the `sent` events.
fn compacted_since(far: &[Value], sent: usize) -> bool {
    far.iter()
        .skip(sent)
        .any(|line| line["event"]["type"] == "context_compacted")
}

/// The hosted models the returned events show were called, each once, in order.
fn hosted_models(added: &[Value], is_local: impl Fn(&str) -> bool) -> Vec<String> {
    let mut specs: Vec<String> = Vec::new();
    for line in added {
        if line["event"]["type"] != "model_call_completed" {
            continue;
        }
        let Some(spec) = line["event"]["model"].as_str() else {
            continue;
        };
        if !is_local(spec) && !specs.iter().any(|had| had == spec) {
            specs.push(spec.to_string());
        }
    }
    specs
}

/// The notice written when a session comes back.
fn returned_notice(computer: &str, specs: &[String]) -> String {
    let providers: Vec<&str> = specs
        .iter()
        .map(|spec| {
            spec.split_once(':')
                .map_or(spec.as_str(), |(provider, _)| provider)
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut text = format!("Back from `{computer}`. Its copy is still there.");
    for provider in providers {
        text.push_str(&format!(
            " Messages were sent to `{provider}` there. Imperium cannot take them back; \
             `{provider}`'s own rules decide how long they are kept."
        ));
    }
    text
}

/// What the preview says about the files on this side.
fn work_lines(root: &Path) -> Vec<String> {
    use crate::safe_git;
    let Some(top) = safe_git::toplevel(root) else {
        return vec!["Here: the folder is not a Git repository".into()];
    };
    let commit = safe_git::head(&top).map_or_else(
        || "no commit".to_string(),
        |sha| sha.chars().take(12).collect(),
    );
    let branch = safe_git::run(safe_git::command(&top).args(["rev-parse", "--abbrev-ref", "HEAD"]))
        .map_or_else(|_| "unknown".to_string(), |out| safe_git::text(&out));
    let changes = safe_git::run(&mut safe_git::status(&top)).map_or_else(
        |_| "unknown".to_string(),
        |out| safe_git::text(&out).lines().count().to_string(),
    );
    vec![
        format!("Here: branch {branch}, commit {commit}, uncommitted changes: {changes}"),
        "There: a new empty folder; no branch, commit or files go along".into(),
    ]
}

/// Cuts off a last line that a crash left half written, so appending does not join onto it.
fn drop_torn_line(journal: &Path) -> std::io::Result<()> {
    let bytes = match std::fs::read(journal) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if bytes.is_empty() || bytes.ends_with(b"\n") {
        return Ok(());
    }
    let whole = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    let file = std::fs::OpenOptions::new().write(true).open(journal)?;
    file.set_len(whole as u64)?;
    file.sync_all()
}

/// Home's conversation with what was added there; the far one whole when it was compacted,
/// since its text is no longer the same messages.
fn conversation(
    base: Option<Vec<Value>>,
    far: Vec<Value>,
    sent: usize,
    compacted: bool,
) -> Vec<Value> {
    match base {
        Some(mut base) if !compacted && base.len() == sent && far.len() >= sent => {
            base.extend(far.into_iter().skip(sent));
            base
        }
        _ => far,
    }
}

impl DaemonState {
    /// Whether `id` was handed over and runs on the other computer.
    pub(crate) fn handover_away(&self, id: &str) -> bool {
        matches!(self.home_record(id), Ok(Some((_, side))) if side.state == Home::Away)
    }

    async fn connect_remote(&self, name: &str) -> Result<(Client, String), String> {
        if !plain(name) {
            return Err("that is not the name of a saved remote".into());
        }
        let path = self
            .paths
            .data_dir()
            .join("remotes")
            .join(format!("{name}.json"));
        let record = imperium_protocol::discovery::read_remote(&path)
            .map_err(|_| format!("there is no saved remote named {name}"))?;
        let mut endpoint = record.endpoint;
        if endpoint.url.starts_with("wss://") {
            let secret = format!("remote.{name}.token")
                .parse::<SecretName>()
                .map_err(|_| "that is not the name of a saved remote".to_string())?;
            endpoint.token = self
                .secrets
                .load(&secret)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("no token is stored for the remote {name}"))?;
        }
        let pin = record
            .pin
            .as_deref()
            .map(str::parse::<SpkiPin>)
            .transpose()
            .map_err(|_| "the recorded pin cannot be read".to_string())?;
        let us = Peer {
            name: "imperium-core".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        };
        let client = tokio::time::timeout(CALL_LIMIT, Client::connect_pinned(&endpoint, pin, us))
            .await
            .map_err(|_| "the other computer did not answer in time".to_string())?
            .map_err(|error| format!("could not reach {name}: {error}"))?;
        let how = if endpoint.url.starts_with("wss://") {
            "over TLS"
        } else {
            "over a forwarded socket"
        };
        Ok((client, how.to_string()))
    }

    /// The token `start` must carry: it names the session as it is now and where it goes.
    fn handover_token(&self, id: &str, remote: &str) -> Result<String, String> {
        let journal = std::fs::read(self.journal_path(id)).map_err(say)?;
        let record = std::fs::read(
            self.paths
                .data_dir()
                .join("remotes")
                .join(format!("{remote}.json")),
        )
        .map_err(|_| format!("there is no saved remote named {remote}"))?;
        let mut hash = Sha256::new();
        for part in [id.as_bytes(), remote.as_bytes(), &record, &journal] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
        Ok(hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// Why session `id` cannot leave now, if so.
    fn may_leave(&self, id: &str) -> Result<(), String> {
        if !plain(id) {
            return Err("that is not a session id".into());
        }
        let session = self
            .session(id)
            .ok_or_else(|| format!("session {id} is not running here; resume it first"))?;
        let placement = self.placement(id);
        refuse_runs(&placement.marks)?;
        self.check_movable(&session, &placement)
    }

    fn set_home(
        &self,
        id: &str,
        record: &Record,
        side: HomeSide,
        event: &str,
    ) -> Result<(), String> {
        let _lock = self.handover_lock();
        let mut record = record.clone();
        (record.state, record.epoch) = (State::Home(side.state), side.epoch);
        self.put_handover(id, &record, event)
    }

    fn home_record(&self, id: &str) -> Result<Option<(Record, HomeSide)>, String> {
        if !plain(id) {
            return Err("that is not a session id".into());
        }
        if self.restored_ids().iter().any(|held| held == id) {
            return Err(
                "this installation was restored from a backup: decide about it first".into(),
            );
        }
        match load(&self.record_path(id)) {
            Loaded::Never => Ok(None),
            Loaded::Unreadable => {
                Err("the record of who may run this session cannot be read".into())
            }
            Loaded::Record(record) => match record.state {
                State::Home(state) => {
                    let side = HomeSide {
                        state,
                        epoch: record.epoch,
                    };
                    Ok(Some((record, side)))
                }
                State::Far(_) => Err("this session was handed to this computer".into()),
            },
        }
    }

    /// What the user reads before a hand-over. Nothing of the session is sent.
    pub(crate) async fn handover_preview(
        self: Arc<Self>,
        params: HandoverParams,
    ) -> Result<HandoverPreview, String> {
        let id = params.session_id.clone();
        let remote = params.remote.clone().ok_or("name the saved remote")?;
        if params.model.is_some() || params.environment_id.is_some() {
            return Err("choosing a model or a project is not supported yet".into());
        }
        if params.files && !self.handover_files_on() {
            return Err("handover.files is off on this computer".into());
        }
        self.may_leave(&id)?;
        let token = self.handover_token(&id, &remote)?;
        let (mut client, how) = self.connect_remote(&remote).await?;
        let hello = ask::<HandoverHello>(&mut client, about(&id, Epoch::default())).await?;
        if !hello.accepts {
            return Err("the other computer does not take hand-overs".into());
        }
        let (state, session) = (Arc::clone(&self), id.clone());
        let report = off_thread(move || state.handover_report(&session)).await?;
        let size = std::fs::metadata(self.journal_path(&id)).map_or(0, |found| found.len());
        let masked: u64 = report
            .counts
            .iter()
            .map(|found| u64::from(found.count))
            .sum();
        let session = self.session(&id).ok_or("the session is not running")?;
        let root = session.workspace().root().to_path_buf();
        let work = off_thread(move || Ok(work_lines(&root))).await?;
        let model = session
            .model()
            .unwrap_or_else(|| "none chosen yet".to_string());
        let mut lines = vec![
            format!("Computer: {} ({remote}), reached {how}", hello.computer),
            format!("Conversation size: {size} bytes"),
            format!("known secrets and passages that look like secrets are masked: {masked}"),
            "other secrets may be in the text unnoticed".into(),
        ];
        lines.extend(work);
        let files = self.plan_files(&id, params.files, hello.files).await?;
        lines.push(files.line);
        lines.extend([
            "Tools, connectors and secrets: none go along, and what is there was not checked"
                .into(),
            "Rules there: that computer's default permissions; no allowance goes along".into(),
            format!(
                "Model there: {model}, if that computer has it; it may be hosted and will read \
                 the whole conversation"
            ),
            "The operator of that computer can read all of it".into(),
        ]);
        let (token, sent, left_out) = match files.taken {
            Some((snapshot, _)) => (
                format!("{token}:{}", snapshot.commit),
                true,
                snapshot
                    .left_out
                    .iter()
                    .map(|left| format!("{}: {}", left.path, left.reason.words()))
                    .collect(),
            ),
            None => (token, false, vec!["project files are not sent".into()]),
        };
        Ok(HandoverPreview {
            token,
            lines,
            files: sent,
            left_out,
            ..HandoverPreview::default()
        })
    }

    /// Hands the session to the saved remote. Repeating it after a failure settles the last
    /// attempt first.
    pub(crate) async fn handover_start(
        self: Arc<Self>,
        params: HandoverParams,
    ) -> Result<HandoverStatusResult, String> {
        let id = params.session_id.clone();
        let _busy = Busy::take(&id)?;
        if !self.has_outside_marker_place() {
            return Err(
                "set `handover.marker_file` to a file outside the data folder first: \
                        without it a restored backup would not be noticed"
                    .into(),
            );
        }
        if let Some((record, mut side)) = self.home_record(&id)? {
            match side.state {
                // A copy that was brought back and not closed yet would be orphaned.
                Home::Here => self.copy_is_closed(&id, &record.peer).await?,
                // Nothing was told to run it: give up that attempt and start anew.
                Home::Preparing => {
                    side.cancel();
                    self.set_home(&id, &record, side, "cancelled")?;
                }
                Home::Away => {
                    let (mut client, _) = self.connect_remote(&record.peer).await?;
                    let answer =
                        ask::<HandoverStateCall>(&mut client, about(&id, side.epoch)).await?;
                    let answer = match answer.state {
                        // Staged, or frozen because a release was lost: tell it to run.
                        HandoverState::Receiving | HandoverState::Frozen => {
                            ask::<HandoverActivate>(&mut client, about(&id, side.epoch)).await?
                        }
                        _ => answer,
                    };
                    return match answer.state {
                        HandoverState::Active => Ok(away(&record.peer, HandoverState::Active)),
                        HandoverState::Cancelled => self.never_ran(&id, &record, side),
                        HandoverState::Frozen => {
                            Err("it is frozen on the other computer: bring it back".into())
                        }
                        _ => Err("the other computer does not run it: continue it here as a \
                                  branch"
                            .into()),
                    };
                }
                Home::Returning => return Err("it is on its way back: bring it back".into()),
            }
        }
        let remote = params.remote.clone().ok_or("name the saved remote")?;
        self.may_leave(&id)?;
        if params.files && !self.handover_files_on() {
            return Err("handover.files is off on this computer".into());
        }
        let (mut client, _) = self.connect_remote(&remote).await?;
        let hello = ask::<HandoverHello>(&mut client, about(&id, Epoch::default())).await?;
        if !hello.accepts {
            return Err("the other computer does not take hand-overs".into());
        }
        // The files are taken again: the token names their snapshot, so what was previewed is
        // what goes.
        let files = self.plan_files(&id, params.files, hello.files).await?;
        let mut token = self.handover_token(&id, &remote)?;
        if let Some((snapshot, _)) = &files.taken {
            token = format!("{token}:{}", snapshot.commit);
        }
        if params.token.as_deref() != Some(token.as_str()) {
            return Err("look at the preview again: the session or the remote changed".into());
        }
        self.begin_handover(&id, &remote)?;
        let (record, mut side) = self
            .home_record(&id)?
            .ok_or("the record of this hand-over is gone")?;
        // The calls above take time, and a turn or a message may have come meanwhile. The
        // freeze is in place now, so what this look finds is final.
        let still = self.may_leave(&id).and_then(|()| {
            if params.token.as_deref() == Some(self.handover_token(&id, &remote)?.as_str()) {
                Ok(())
            } else {
                Err("look at the preview again: the session or the remote changed".into())
            }
        });
        if let Err(why) = still {
            side.cancel();
            self.set_home(&id, &record, side, "cancelled")?;
            return Err(why);
        }
        match self
            .send_bundle(&mut client, &id, &record, side.epoch, files.taken)
            .await
        {
            Ok(sent) => {
                // From here home cannot run it.
                side.answered(Status {
                    far: Far::Staged,
                    epoch: side.epoch,
                });
                self.set_home(&id, &sent, side, "away")?;
                ask::<HandoverActivate>(&mut client, about(&id, side.epoch))
                    .await
                    .map_err(|why| format!("{why}; start again to finish the hand-over"))?;
                Ok(away(&remote, HandoverState::Active))
            }
            Err(why) => {
                side.cancel();
                self.set_home(&id, &record, side, "cancelled")?;
                let _ = ask::<HandoverCancel>(&mut client, about(&id, side.epoch)).await;
                Err(why)
            }
        }
    }

    /// Refuses a new hand-over while the copy of the last one is still on `peer`: its record
    /// is what `close` needs.
    async fn copy_is_closed(self: &Arc<Self>, id: &str, peer: &str) -> Result<(), String> {
        let list = self.stage_dir(id).join("unreturned.json");
        if !list.is_file() {
            return Ok(());
        }
        let refused = || {
            format!(
                "close the copy on {peer} first; if that computer is gone for good, forget the \
                 copy instead (`imperium session forget-copy {id}`)"
            )
        };
        let (mut client, _) = self.connect_remote(peer).await.map_err(|_| refused())?;
        let answer = ask::<HandoverStateCall>(&mut client, about(id, Epoch::default()))
            .await
            .map_err(|_| refused())?;
        if !no_copy(answer.state) {
            return Err(refused());
        }
        std::fs::remove_file(list).map_err(say)
    }

    /// The user's way out when the computer that holds the last copy is gone: drops what `close`
    /// needs, so the session can be handed over again. Nothing is erased over there.
    pub(crate) fn forget_far_copy(&self, id: &str) -> Result<(), String> {
        let _busy = Busy::take(id)?;
        let (record, side) = self
            .home_record(id)?
            .ok_or("this session was not handed over")?;
        let list = self.stage_dir(id).join("unreturned.json");
        if side.state != Home::Here || !list.is_file() {
            return Err("there is no copy elsewhere to forget".into());
        }
        std::fs::remove_file(list).map_err(say)?;
        self.handover_audit("forgot-copy", id, &record.peer);
        Ok(())
    }

    /// The other computer dropped the copy before it ever ran: the session is here again.
    fn never_ran(
        &self,
        id: &str,
        record: &Record,
        mut side: HomeSide,
    ) -> Result<HandoverStatusResult, String> {
        side.answered(Status {
            far: Far::Tombstone(Ended::NeverActivated),
            epoch: side.epoch,
        });
        self.set_home(id, record, side, "cancelled")?;
        self.load_returned(id);
        Ok(away(&record.peer, HandoverState::Cancelled))
    }

    /// Builds the bundle of the frozen session, keeps a copy to compare with, and uploads it.
    async fn send_bundle(
        self: &Arc<Self>,
        client: &mut Client,
        id: &str,
        record: &Record,
        epoch: Epoch,
        files: Option<(Snapshot, PathBuf)>,
    ) -> Result<Record, String> {
        let (state, session) = (Arc::clone(self), id.to_string());
        let (bytes, record) = {
            let mut record = record.clone();
            off_thread(move || {
                let dir = state.stage_dir(&session);
                std::fs::create_dir_all(&dir).map_err(say)?;
                let journal = state.journal_path(&session);
                for (from, to) in [
                    (
                        imperium_engine::messages_path(&journal),
                        "base-conversation.json",
                    ),
                    (imperium_engine::turns_path(&journal), "base-turns.jsonl"),
                ] {
                    let to = dir.join(to);
                    let _ = std::fs::remove_file(&to);
                    if from.is_file() {
                        std::fs::copy(from, to).map_err(say)?;
                    }
                }
                let sent = dir.join("sent.zip");
                state.handover_bundle(&session, &sent)?;
                let bundle = import::read(&sent)?;
                record.events = lines_of(bundle.files.get("journal.jsonl")).len() as u64;
                record.bundle_sha256 = bundle.sha256;
                Ok((std::fs::read(&sent).map_err(say)?, record))
            })
            .await?
        };
        let piece = HANDOVER_PIECE_BYTES as usize;
        let count = bytes.len().div_ceil(piece);
        for (index, data) in bytes.chunks(piece).enumerate() {
            ask::<HandoverPut>(
                client,
                HandoverPutParams {
                    session_id: id.to_string(),
                    epoch: epoch.0,
                    offset: (index * piece) as u64,
                    data: base64::engine::general_purpose::STANDARD.encode(data),
                    last: index + 1 == count,
                    files: false,
                    left_out: Vec::new(),
                },
            )
            .await?;
        }
        if let Some((snapshot, top)) = files {
            let dir = self.files_dir(id);
            super::files::remember(&dir, &top, id, epoch, &snapshot)?;
            let bytes = std::fs::read(dir.join("outgoing.bundle")).map_err(say)?;
            let left: Vec<String> = snapshot.left_out.iter().map(|l| l.path.clone()).collect();
            let count = bytes.len().div_ceil(piece);
            for (index, data) in bytes.chunks(piece).enumerate() {
                let last = index + 1 == count;
                ask::<HandoverPut>(
                    client,
                    HandoverPutParams {
                        session_id: id.to_string(),
                        epoch: epoch.0,
                        offset: (index * piece) as u64,
                        data: base64::engine::general_purpose::STANDARD.encode(data),
                        last,
                        files: true,
                        left_out: if last { left.clone() } else { Vec::new() },
                    },
                )
                .await?;
            }
        } else {
            // Nothing went along: an earlier hand-over's files are not this one's.
            let _ = std::fs::remove_file(self.files_dir(id).join("sent.json"));
        }
        Ok(record)
    }

    /// Whether project files go along, with the line the preview says about it.
    async fn plan_files(
        self: &Arc<Self>,
        id: &str,
        asked: bool,
        far_takes: bool,
    ) -> Result<FilesPlan, String> {
        let stays = |line: &str| FilesPlan {
            line: line.to_string(),
            taken: None,
        };
        if !asked {
            return Ok(stays("Project files: they stay here"));
        }
        if !far_takes {
            return Ok(stays(
                "Project files: the other computer does not take files, so they stay here and \
                 the conversation goes alone",
            ));
        }
        let (state, session) = (Arc::clone(self), id.to_string());
        let taken = off_thread(move || state.home_files(&session)).await?;
        Ok(match taken {
            None => stays("Project files: the folder is not a Git repository, so files stay here"),
            Some((snapshot, top)) => FilesPlan {
                line: format!(
                    "Project files: {} go along without history, {} stay here",
                    snapshot.sent.len(),
                    snapshot.left_out.len()
                ),
                taken: Some((snapshot, top)),
            },
        })
    }

    /// Freezes the far side, fetches what it did and appends it here. A failure lets the far
    /// side run on.
    pub(crate) async fn handover_bring_back(
        self: Arc<Self>,
        id: String,
    ) -> Result<HandoverStatusResult, String> {
        let _busy = Busy::take(&id)?;
        let (record, mut side) = self
            .home_record(&id)?
            .ok_or("this session was not handed over")?;
        if !matches!(side.state, Home::Away | Home::Returning) {
            return Err("this session is not on another computer".into());
        }
        let (mut client, _) = self.connect_remote(&record.peer).await?;
        let answer = ask::<HandoverFreeze>(&mut client, about(&id, side.epoch)).await?;
        if side.state == Home::Away && answer.state == HandoverState::Cancelled {
            return self.never_ran(&id, &record, side);
        }
        if answer.state != HandoverState::Frozen {
            return Err("the other computer could not freeze it: wait for its turn to end".into());
        }
        if side.state == Home::Away {
            if let Some(status) = far_status(&answer, side.epoch) {
                side.answered(status);
            }
            self.set_home(&id, &record, side, "returning")?;
        }
        let fetched = self
            .fetch_and_merge(&mut client, &id, &record, side.epoch)
            .await;
        if let Err(why) = &fetched {
            let why = why.clone();
            if let Some(request) = side.release() {
                self.set_home(&id, &record, side, "released")?;
                let crate::handover::Request::Activate(epoch) = request else {
                    return Err(why);
                };
                let _ = ask::<HandoverRelease>(&mut client, about(&id, epoch)).await;
            }
            return Err(format!("{why}; the session goes on there"));
        }
        let unreturned = ask::<HandoverUnreturned>(&mut client, about(&id, side.epoch))
            .await
            .map(|answer| answer.unreturned)
            .unwrap_or_default();
        let list = serde_json::to_vec(&unreturned).map_err(say)?;
        write_flushed(&self.stage_dir(&id).join("unreturned.json"), &list).map_err(say)?;
        side.finish_return();
        self.set_home(&id, &record, side, "returned")?;
        // The work is home either way: after a restart the session may not be loaded yet.
        self.load_returned(&id);
        Ok(HandoverStatusResult {
            state: HandoverState::Returned,
            computer: Some(record.peer),
            unreturned,
            question: fetched.ok().flatten().map(|report| {
                if report.lines.is_empty() {
                    report.summary
                } else {
                    format!("{}: {}", report.summary, report.lines.join(", "))
                }
            }),
            start_unavailable: false,
        })
    }

    async fn fetch_and_merge(
        self: &Arc<Self>,
        client: &mut Client,
        id: &str,
        record: &Record,
        epoch: Epoch,
    ) -> Result<Option<super::files::Report>, String> {
        let bytes = fetch(client, id, epoch, false).await?;
        // The files are fetched before anything changes here: a lost link lets the far side
        // run on instead of losing them.
        let sent_files = self.files_dir(id).join("sent.json").is_file();
        let changed = if sent_files {
            Some(fetch(client, id, epoch, true).await?)
        } else {
            None
        };
        let (state, session, computer) = (Arc::clone(self), id.to_string(), record.peer.clone());
        off_thread(move || {
            let path = state.stage_dir(&session).join("returned.zip");
            write_flushed(&path, &bytes).map_err(say)?;
            // Stops it here before its files change. Not the archive: the session is frozen,
            // and archiving would also remove its worktrees.
            let unloaded = state.unload_for_return(&session)?;
            // Refused files never keep the conversation away: the far copy still has them.
            let report = changed.map(|changed| {
                let dir = state.files_dir(&session);
                write_flushed(&dir.join("returned.bundle"), &changed)
                    .map_err(say)
                    .and_then(|()| super::files::make_branch(&dir, &session, false))
                    .unwrap_or_else(|why| super::files::Report {
                        summary: format!(
                            "the returned files were not taken ({why}); they stay on {computer}"
                        ),
                        lines: Vec::new(),
                    })
            });
            let told = report.as_ref().map(|report| report.summary.as_str());
            let merged = state.merge_returned(&session, &path, &computer, epoch, told);
            if unloaded.is_some() {
                state.load_returned(&session);
            }
            // Only now may the old one end: its subscribers then find the new one.
            drop(unloaded);
            merged?;
            Ok(report)
        })
        .await
    }

    fn merge_returned(
        &self,
        id: &str,
        returned: &Path,
        computer: &str,
        epoch: Epoch,
        files: Option<&str>,
    ) -> Result<(), String> {
        let dir = self.stage_dir(id);
        let far = import::read_returned(returned)?;
        let sent = import::read(&dir.join("sent.zip"))?;
        if far.manifest.session_id != id {
            return Err("what came back is of another session".into());
        }
        let sent_events = lines_of(sent.files.get("journal.jsonl"));
        let since: Since = far
            .files
            .get(crate::bundle::SINCE)
            .and_then(|bytes| serde_json::from_slice(bytes).ok())
            .ok_or("what came back does not say what it goes on from")?;
        if since.base_sha256 != sent.sha256 || since.events != sent_events.len() as u64 {
            return Err("what came back does not go on from what was sent".into());
        }
        // The far side's history: what was sent, then what it did.
        let mut far_events = sent_events.clone();
        far_events.extend(lines_of(far.files.get("journal.jsonl")));
        let journal = self.journal_path(id);
        drop_torn_line(&journal).map_err(say)?;
        // Every segment: what an earlier merge appended may have been rotated out.
        let have = lines_of(
            imperium_engine::journal_bytes(&journal)
                .ok()
                .map(|(bytes, _)| bytes)
                .as_ref(),
        );
        let added = to_append(&have, &far_events, sent_events.len(), epoch);
        // Of everything the far side did, not of what is still to be appended: a merge that is
        // repeated has its events already, and must write the same conversation again.
        let compacted = compacted_since(&far_events, sent_events.len());

        if let Some(far_messages) = array_of(far.files.get("conversation.json")) {
            let base = array_of(
                std::fs::read(dir.join("base-conversation.json"))
                    .ok()
                    .as_ref(),
            );
            let sent_len = array_of(sent.files.get("conversation.json")).map_or(0, |a| a.len());
            let merged = conversation(base, far_messages, sent_len, compacted);
            let bytes = serde_json::to_vec(&merged).map_err(say)?;
            write_flushed(&imperium_engine::messages_path(&journal), &bytes).map_err(say)?;
        }

        let sent_turns = lines_of(sent.files.get("turns.jsonl")).len();
        let mut turns = std::fs::read(dir.join("base-turns.jsonl")).unwrap_or_default();
        for turn in lines_of(far.files.get("turns.jsonl"))
            .iter()
            .skip(sent_turns)
        {
            turns.extend(format!("{turn}\n").into_bytes());
        }
        if !turns.is_empty() {
            write_flushed(&imperium_engine::turns_path(&journal), &turns).map_err(say)?;
        }

        // Subagents that are new or went on there.
        let agents = imperium_engine::agents_dir(&journal);
        for (name, content) in &far.files {
            if let Some(("agents", file)) = name.split_once('/')
                && sent.files.get(name) != Some(content)
                && let Some(record) =
                    returned_agent(file, std::fs::read(agents.join(file)).ok(), content)
            {
                write_flushed(&agents.join(file), &record).map_err(say)?;
            }
        }

        let mut text = String::new();
        for line in &added {
            text.push_str(&format!("{line}\n"));
        }
        let specs = hosted_models(&added, |spec| {
            self.resolve_model(Some(spec))
                .is_ok_and(|model| model.local)
        });
        // Marked like a returned event, so a repeated merge writes it once.
        let mark = far_events.len() as u64;
        let noted = have
            .iter()
            .any(|line| line["handover"]["epoch"] == epoch.0 && line["handover"]["index"] == mark);
        if !noted {
            let notice = AgentEvent {
                agent_id: ROOT_AGENT.to_string(),
                event: SessionEvent::Notice {
                    message: match files {
                        Some(files) => format!("{}; {files}", returned_notice(computer, &specs)),
                        None => returned_notice(computer, &specs),
                    },
                },
            };
            let mut notice = serde_json::to_value(&notice).map_err(say)?;
            notice["at_ms"] = (chrono::Utc::now().timestamp_millis().max(0) as u64).into();
            notice["handover"] = serde_json::json!({"epoch": epoch.0, "index": mark});
            text.push_str(&notice.to_string());
            text.push('\n');
        }
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&journal)
            .map_err(say)?;
        file.write_all(text.as_bytes()).map_err(say)?;
        file.sync_all().map_err(say)?;
        for spec in &specs {
            imperium_engine::record_sent(&journal, spec).map_err(say)?;
        }
        Ok(())
    }

    /// Erases the far copy of a session that is home again, agreeing to the list of what stays
    /// there that bringing it back showed.
    pub(crate) async fn handover_close_far(
        self: Arc<Self>,
        id: String,
    ) -> Result<HandoverStatusResult, String> {
        let _busy = Busy::take(&id)?;
        let (record, side) = self
            .home_record(&id)?
            .ok_or("this session was not handed over")?;
        if side.state != Home::Here || side.epoch.0 == 0 {
            return Err("bring the session back first".into());
        }
        let list: Vec<String> = std::fs::read(self.stage_dir(&id).join("unreturned.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or("bring the session back first")?;
        let (mut client, _) = self.connect_remote(&record.peer).await?;
        let params = serde_json::json!({
            "session_id": id,
            "epoch": side.epoch.0 - 1,
            "list_sha256": far::list_sha256(&list),
        });
        let closed = tokio::time::timeout(CALL_LIMIT, client.call_value("handover.close", params))
            .await
            .map_err(|_| "the other computer did not answer in time".to_string())?;
        if let Err(error) = closed {
            // Its operator may have erased the copy already.
            let answer = ask::<HandoverStateCall>(&mut client, about(&id, side.epoch)).await?;
            // `returned` and `closed` are stored before the erasing: after a failed close the
            // copy may still be there, and the far side takes a repeated close.
            if !matches!(answer.state, HandoverState::None | HandoverState::Cancelled) {
                return Err(format!("the other computer: {error}"));
            }
        }
        let _ = std::fs::remove_dir_all(self.stage_dir(&id));
        Ok(HandoverStatusResult {
            state: HandoverState::Closed,
            computer: Some(record.peer),
            unreturned: list,
            question: None,
            start_unavailable: false,
        })
    }
}

/// Whether an answer says that the other computer holds no copy of the session.
fn no_copy(state: HandoverState) -> bool {
    matches!(
        state,
        HandoverState::None
            | HandoverState::Cancelled
            | HandoverState::Returned
            | HandoverState::Closed
    )
}

fn away(computer: &str, state: HandoverState) -> HandoverStatusResult {
    HandoverStatusResult {
        state,
        computer: Some(computer.to_string()),
        unreturned: Vec::new(),
        question: None,
        start_unavailable: false,
    }
}

/// The parts of an agent's record that are its conversation and results. Everything else says
/// what it may do and which model it uses, and is home's to say.
const RETURNED_FIELDS: [&str; 12] = [
    "conversation",
    "program_calls",
    "turn_started_ms",
    "status",
    "resumable",
    "turns",
    "messages",
    "usage",
    "cost_usd",
    "plan",
    "last_report",
    "updated_at_ms",
];

/// What to keep of the agent record `file` that came back: home's record with the far
/// conversation and results, or for an agent home does not know, one with no instructions,
/// tool list or model choice of its own, under the limit of a turn. `None` for a file that is
/// not an agent's record, or when home's own cannot be read.
fn returned_agent(file: &str, home: Option<Vec<u8>>, far: &[u8]) -> Option<Vec<u8>> {
    let Ok(Value::Object(mut far)) = serde_json::from_slice::<Value>(far) else {
        return None;
    };
    let id = far.get("agent_id")?.as_str()?;
    if file.strip_suffix(".json") != Some(id) {
        return None;
    }
    let record = match home {
        Some(home) => {
            let Ok(Value::Object(mut home)) = serde_json::from_slice::<Value>(&home) else {
                return None;
            };
            for field in RETURNED_FIELDS {
                if let Some(value) = far.remove(field) {
                    home.insert(field.into(), value);
                }
            }
            // A report's schema is home's; what was submitted against it comes back.
            if let (Some(Value::Object(report)), Some(Value::Object(sent))) =
                (home.get_mut("report"), far.remove("report"))
            {
                for (key, value) in sent {
                    if key != "schema" && key != "repairs" {
                        report.insert(key, value);
                    }
                }
            }
            if far.get("turn_capped") == Some(&Value::Bool(true)) {
                home.insert("turn_capped".into(), true.into());
            }
            home
        }
        None => {
            for field in [
                "named",
                "chosen",
                "frozen",
                "pool",
                "kind",
                "harness",
                "knowledge",
            ] {
                far.remove(field);
            }
            far.insert("turn_capped".into(), true.into());
            far
        }
    };
    serde_json::to_vec(&record).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_repeated_merge_still_sees_the_far_compaction() {
        let sent = json!({"event": {"type": "turn_started"}});
        let compaction = json!({"event": {"type": "context_compacted"}});
        let far = vec![sent, compaction.clone()];
        // Asked of the whole far history, whatever the journal here already holds.
        assert!(compacted_since(&far, 1));
        assert!(!compacted_since(&[compaction], 1));
    }

    #[test]
    fn only_new_allowed_events_come_home_and_only_once() {
        let line = |kind: &str| json!({"agent_id": "root", "event": {"type": kind}});
        let sent = [line("turn_started")];
        let far = [sent[0].clone(), line("model_changed"), line("text_delta")];
        let added = to_append(&sent, &far, 1, Epoch(3));
        assert_eq!(added.len(), 1);
        assert_eq!(added[0]["handover"]["epoch"], json!(3));
        assert_eq!(added[0]["handover"]["index"], json!(2));
        assert!(to_append(&added, &far, 1, Epoch(3)).is_empty());
        // A later try under a new epoch adds nothing that is there already.
        assert!(to_append(&added, &far, 1, Epoch(4)).is_empty());
    }

    #[test]
    fn a_compacted_conversation_is_taken_whole() {
        let base = vec![json!("secret")];
        let far = vec![json!("masked"), json!("new")];
        assert_eq!(
            conversation(Some(base.clone()), far.clone(), 1, false),
            vec![json!("secret"), json!("new")]
        );
        assert_eq!(conversation(Some(base), far.clone(), 1, true), far);
    }

    #[test]
    fn a_merge_stopped_anywhere_and_repeated_returns_each_event_once() {
        let line = |kind: &str| json!({"agent_id": "root", "event": {"type": kind}});
        let sent = vec![line("turn_started")];
        let far = [
            sent[0].clone(),
            line("turn_started"),
            line("text_delta"),
            line("turn_completed"),
        ];
        let whole = to_append(&sent, &far, 1, Epoch(1));
        for stopped in 0..=whole.len() {
            let mut have = sent.clone();
            have.extend_from_slice(&whole[..stopped]);
            let rest = to_append(&have, &far, 1, Epoch(1));
            have.extend(rest);
            assert_eq!(have.len(), 1 + whole.len(), "stopped after {stopped}");
        }
    }

    #[test]
    fn a_torn_last_line_is_dropped() {
        let folder = tempfile::tempdir().unwrap();
        let journal = folder.path().join("s.jsonl");
        std::fs::write(&journal, "{\"a\":1}\n{\"b\":").unwrap();
        drop_torn_line(&journal).unwrap();
        assert_eq!(std::fs::read_to_string(&journal).unwrap(), "{\"a\":1}\n");
    }

    #[test]
    fn the_notice_names_the_hosted_providers_used_there() {
        let call = |model: &str| json!({"event": {"type": "model_call_completed", "model": model}});
        let added = [call("anthropic:x"), call("ollama:y"), call("anthropic:x")];
        let specs = hosted_models(&added, |spec| spec.starts_with("ollama:"));
        assert_eq!(specs, ["anthropic:x"]);
        let notice = returned_notice("box", &specs);
        assert!(notice.contains("`box`") && notice.contains("`anthropic`"));
        assert!(!notice.contains("ollama"));
    }

    #[test]
    fn one_call_at_a_time() {
        let first = Busy::take("s-busy").unwrap();
        assert!(Busy::take("s-busy").is_err());
        drop(first);
        assert!(Busy::take("s-busy").is_ok());
    }

    #[tokio::test]
    async fn an_older_far_side_gets_the_conversation_alone_and_says_so() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let plan = state.plan_files("s1", true, false).await.unwrap();
        assert!(plan.taken.is_none());
        assert!(plan.line.contains("does not take files"), "{}", plan.line);
    }

    #[test]
    fn a_returned_agent_record_changes_no_rights() {
        let home = br#"{"agent_id":"t1","model":"local","turn_capped":true,"named":{"name":"r","prompt":"p","tools":["read_file"]},"conversation":[]}"#;
        let far = br#"{"agent_id":"t1","model":"hosted","turn_capped":false,"chosen":"hosted","named":{"name":"r","prompt":"other","tools":null},"conversation":[1]}"#;
        let kept = returned_agent("t1.json", Some(home.to_vec()), far).unwrap();
        let kept: Value = serde_json::from_slice(&kept).unwrap();
        let home: Value = serde_json::from_slice(home).unwrap();
        for field in ["model", "turn_capped", "named"] {
            assert_eq!(kept[field], home[field], "{field}");
        }
        assert_eq!(kept.get("chosen"), None);
        assert_eq!(kept["conversation"], serde_json::json!([1]));
        let new = returned_agent("t1.json", None, far).unwrap();
        let new: Value = serde_json::from_slice(&new).unwrap();
        assert_eq!((new.get("chosen"), new.get("named")), (None, None));
        assert_eq!(new["turn_capped"], Value::Bool(true));
        assert_eq!(returned_agent("ratio-key.sealed", None, far), None);
    }
}
