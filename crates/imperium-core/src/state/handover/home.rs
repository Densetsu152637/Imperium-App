//! The home side of a hand-over: the daemon that owns the session drives the other computer
//! with the far-side calls. Only the user starts one (the gate is in `rpc/handover.rs`).
//!
//! The record decides: it is stored as `away` before the far side is told to run the session,
//! so a crash at any step leaves at most one owner. What comes back is untrusted: home's
//! journal is only appended to, and only with events of the conversation.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use imperium_client::{Client, SpkiPin};
use imperium_config::{SecretName, SecretStore as _};
use imperium_protocol::methods::{
    HANDOVER_PIECE_BYTES, HandoverActivate, HandoverCancel, HandoverHello, HandoverParams,
    HandoverPeerParams, HandoverPreview, HandoverPut, HandoverPutParams, HandoverState,
    HandoverStateCall, HandoverStatusResult, Method, Peer,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::far::say;
use super::*;
use crate::bundle::import;
use crate::handover::{Epoch, Far, Home, HomeSide, Status};

/// How long one call to the other computer may take.
const CALL_LIMIT: Duration = Duration::from_secs(600);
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

impl DaemonState {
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
        if params.model.is_some() || params.environment_id.is_some() || params.files {
            return Err("choosing a model, a project or project files is not supported yet".into());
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
        let masked = serde_json::to_string(&report.counts).map_err(say)?;
        Ok(HandoverPreview {
            token,
            lines: vec![
                format!("Computer: {} ({remote}), reached {how}", hello.computer),
                format!("Conversation: {size} bytes"),
                format!("known secrets and passages that look like secrets are masked: {masked}"),
                "other secrets may be in the text unnoticed".into(),
                "Rules there: that computer's default permissions; no allowance goes along".into(),
                "Model there: the one the conversation names, if that computer has it; it may be hosted".into(),
                "the operator of that computer can read all of it".into(),
            ],
            left_out: vec!["project files are not sent".into()],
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
        if let Some((record, mut side)) = self.home_record(&id)? {
            match side.state {
                Home::Here => {}
                // Nothing was told to run it: give up that attempt and start anew.
                Home::Preparing => {
                    side.cancel();
                    self.set_home(&id, &record, side, "cancelled")?;
                }
                Home::Away => {
                    let (mut client, _) = self.connect_remote(&record.peer).await?;
                    let answer =
                        ask::<HandoverStateCall>(&mut client, about(&id, side.epoch)).await?;
                    if answer.state == HandoverState::Receiving {
                        ask::<HandoverActivate>(&mut client, about(&id, side.epoch)).await?;
                    }
                    return Ok(away(&record.peer, HandoverState::Active));
                }
                Home::Returning => return Err("it is on its way back: bring it back".into()),
            }
        }
        let remote = params.remote.clone().ok_or("name the saved remote")?;
        self.may_leave(&id)?;
        if params.token.as_deref() != Some(self.handover_token(&id, &remote)?.as_str()) {
            return Err("look at the preview again: the session or the remote changed".into());
        }
        let (mut client, _) = self.connect_remote(&remote).await?;
        if !ask::<HandoverHello>(&mut client, about(&id, Epoch::default()))
            .await?
            .accepts
        {
            return Err("the other computer does not take hand-overs".into());
        }
        self.begin_handover(&id, &remote)?;
        let (record, mut side) = self
            .home_record(&id)?
            .ok_or("the record of this hand-over is gone")?;
        match self
            .send_bundle(&mut client, &id, &record, side.epoch)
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

    /// Builds the bundle of the frozen session, keeps a copy to compare with, and uploads it.
    async fn send_bundle(
        self: &Arc<Self>,
        client: &mut Client,
        id: &str,
        record: &Record,
        epoch: Epoch,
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
                },
            )
            .await?;
        }
        Ok(record)
    }
}

fn away(computer: &str, state: HandoverState) -> HandoverStatusResult {
    HandoverStatusResult {
        state,
        computer: Some(computer.to_string()),
        unreturned: Vec::new(),
        question: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_call_at_a_time() {
        let first = Busy::take("s-busy").unwrap();
        assert!(Busy::take("s-busy").is_err());
        drop(first);
        assert!(Busy::take("s-busy").is_ok());
    }
}
