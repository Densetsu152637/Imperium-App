//! The prompter side of a read-only pool session: the snapshot of the project, the approval key,
//! `pool.session_start` and what the worker says back. The user's first yes for a project, the
//! user's rules and every other question are the engine's; nothing here answers for the user.
//!
//! What the worker sends is not trusted. A request is re-digested from its own arguments and
//! judged by [`approvals::judge`] against what was left out of what it was sent.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use imperium_config::SecretName;
use imperium_models::{RemoteAsk, RemoteEvent, RemoteFuture, RemoteOffer, RemoteTask};
use imperium_protocol::methods::{PoolRequest, PoolRight, PoolSessionStart, PoolTaskRef};
use imperium_remote_proto::keys::{KEY_LEN, RelaySigningKey};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::approvals::{self, Decision};
use super::infer::{APPROVAL_KEY, DECIDE};
use super::requests::{Pending, Requester};
use super::{Pool, cache, snapshot};
use crate::DaemonState;
use crate::export::redaction::{FinalScan, SessionSecrets};

/// The secret that holds the key this computer signs its answers to a worker with.
const SIGN_SECRET: &str = "imperium.pool.sign";

/// The approval key, made on first use. Errors never hold it.
fn approval_key(daemon: &DaemonState) -> Result<RelaySigningKey, String> {
    let secrets = daemon.secrets();
    let name = SecretName::internal(SIGN_SECRET);
    let failed = |what: String| format!("the secret `{SIGN_SECRET}`: {what}");
    if let Some(stored) = secrets
        .load(&name)
        .map_err(|error| failed(error.to_string()))?
    {
        let seed = approvals::hex_bytes::<KEY_LEN>(&stored)
            .ok_or_else(|| failed("it does not hold a key".into()))?;
        return Ok(RelaySigningKey::from_seed(&seed));
    }
    let key = RelaySigningKey::generate();
    let text = imperium_api::encoding::hex(key.to_seed().as_slice());
    secrets
        .store(&name, &text)
        .map_err(|error| failed(error.to_string()))?;
    Ok(key)
}

struct Offer {
    pool: Weak<Pool>,
    daemon: Arc<DaemonState>,
    requester: Requester,
    peer: String,
    /// The asking session: its secrets are looked for in what is sent.
    session: String,
    worker_key: [u8; KEY_LEN],
    project: PathBuf,
    model: String,
    /// The shipped profile the task runs, by name and closure hash, and its tape's key.
    profile: Option<(String, String)>,
    tape_key: Option<String>,
    approved: bool,
    prepared: snapshot::Prepared,
}

/// Takes the snapshot of `options` with every secret `session` can reach looked for, in place
/// of the look `options` came with. Nothing is offered when the stored secrets cannot be read.
fn scanned_snapshot(
    daemon: &DaemonState,
    session: &str,
    options: &snapshot::Options<'_>,
) -> Result<snapshot::Prepared, String> {
    let scan = FinalScan::of_session(daemon, session).map_err(|error| error.to_string())?;
    snapshot::prepare(&snapshot::Options {
        known: &|bytes| scan.bytes_hold_secret(bytes),
        ..*options
    })
}

/// Makes the snapshot that would be sent. Nothing leaves this computer but the question which
/// earlier snapshot the worker still holds.
pub(super) async fn offer(
    pool: Weak<Pool>,
    ask: RemoteAsk,
) -> Result<Box<dyn RemoteOffer>, String> {
    let pool = pool.upgrade().ok_or("this computer is stopping")?;
    let daemon = pool.owner.upgrade().ok_or("this computer is stopping")?;
    let peer = pool
        .peers
        .with(&ask.worker, PoolRight::Uses)
        .ok_or("this computer may not send that worker work")?;
    let worker_key = peer.noise_key().ok_or("that worker has no key")?.0;
    let requester = pool
        .requester(&peer.id, PoolRight::Uses)
        .ok_or("that worker is not connected")?;
    let data = daemon.data_dir().to_path_buf();
    let record = snapshot::mapping(&data, &peer.id, &ask.project)?;
    let held = match &record.commit {
        Some(commit) => cache::have(&requester, &record.project_id, vec![commit.clone()])
            .await?
            .pop(),
        None => None,
    };
    let (id, project, guarded) = (peer.id.clone(), ask.project.clone(), ask.guarded);
    let (asking, session) = (Arc::clone(&daemon), ask.session.clone());
    let prepared = tokio::task::spawn_blocking(move || {
        scanned_snapshot(
            &asking,
            &session,
            &snapshot::Options {
                data: &data,
                peer: &id,
                project: &project,
                writer: false,
                keep: &BTreeSet::new(),
                guarded: &|path| guarded(path),
                known: &|_| false,
                held: held.as_deref(),
                cap: None,
                #[cfg(test)]
                unfiltered: false,
            },
        )
    })
    .await
    .map_err(|_| "the snapshot could not be made".to_string())??;
    Ok(Box::new(Offer {
        pool: Arc::downgrade(&pool),
        daemon,
        requester,
        peer: peer.id,
        session: ask.session,
        worker_key,
        project: ask.project,
        model: ask.model,
        // Never on the wire while the pool resumes no run.
        profile: ask.profile.filter(|_| pool.ratio_resume_on()),
        tape_key: ask.tape_key.filter(|_| pool.ratio_resume_on()),
        approved: record.approved,
        prepared,
    }))
}

impl RemoteOffer for Offer {
    fn sent(&self) -> &[String] {
        &self.prepared.sent
    }

    fn left_out(&self) -> Vec<(String, String)> {
        self.prepared
            .left_out
            .iter()
            .map(|left| (left.path.clone(), left.reason.clone()))
            .collect()
    }

    fn approved(&self) -> bool {
        self.approved
    }

    fn start(
        self: Box<Self>,
        prompt: String,
    ) -> RemoteFuture<'static, Result<Box<dyn RemoteTask>, String>> {
        Box::pin(async move {
            // The brief leaves this computer, so it is filtered as a hosted model's request is.
            let secrets = Arc::new(SessionSecrets {
                state: Arc::downgrade(&self.daemon),
                session_id: self.session.clone(),
            });
            let prompt = tokio::task::spawn_blocking(move || {
                imperium_engine::text_for_hosted(&prompt, "the paired computer", secrets)
            })
            .await
            .map_err(|_| "the stored secrets could not be read".to_string())??;
            let data = self.daemon.data_dir().to_path_buf();
            snapshot::record_approved(&data, &self.peer, &self.project)?;
            let daemon = Arc::clone(&self.daemon);
            let key = tokio::task::spawn_blocking(move || approval_key(&daemon))
                .await
                .map_err(|_| "the approval key could not be read".to_string())??;
            let public = imperium_api::encoding::hex(&key.public().to_bytes());
            self.requester.tell(json!({APPROVAL_KEY: public})).await?;
            cache::send(&self.requester, &self.prepared).await?;
            if let Some(commit) = &self.prepared.commit {
                snapshot::record_sent(&data, &self.peer, &self.project, commit)?;
            }
            let mut random = [0u8; 16];
            getrandom::fill(&mut random).map_err(|_| "no random numbers".to_string())?;
            let task_id = imperium_api::encoding::hex(&random);
            let start = PoolRequest::SessionStart(PoolSessionStart {
                task_id: task_id.clone(),
                epoch: 0,
                project_id: self.prepared.project_id.clone(),
                commit: self.prepared.commit.clone(),
                prompt,
                model: Some(self.model.clone()),
                writer: false,
                grants: Vec::new(),
                transcript: None,
                tape_key: self.tape_key.clone().filter(|_| self.profile.is_some()),
                profile: self.profile.as_ref().map(|(name, _)| name.clone()),
                profile_hash: self.profile.as_ref().map(|(_, hash)| hash.clone()),
            });
            // Dropped before the task is handed over (a stop, a lost reply), it is cancelled.
            let mut unstarted = CancelUnstarted(Some((self.requester.clone(), task_id.clone())));
            let mut replies = self.requester.send(&start).await?;
            let first = replies
                .next()
                .await
                .ok_or("the connection to the pool worker ended")?;
            if first.get("started").is_none() {
                let why = first["error"]
                    .as_str()
                    .unwrap_or("it did not start the task");
                return Err(super::plain(why, 200));
            }
            let lease_s = first["started"]["lease_s"]
                .as_u64()
                .and_then(|lease| u32::try_from(lease).ok())
                .unwrap_or_default();
            if let Some(pool) = self.pool.upgrade() {
                super::lock(&pool.handoffs).track(
                    &self.peer,
                    &task_id,
                    0,
                    lease_s,
                    false,
                    Instant::now(),
                );
            }
            unstarted.0 = None;
            let task: Box<dyn RemoteTask> = Box::new(Running {
                pool: self.pool.clone(),
                peer: self.peer.clone(),
                lease_s,
                requester: self.requester.clone(),
                replies: Some(replies),
                task_id,
                key,
                worker_key: self.worker_key,
                left_out: self
                    .prepared
                    .left_out
                    .iter()
                    .map(|l| l.path.clone())
                    .collect(),
                calls: HashMap::new(),
                signed: VecDeque::new(),
            });
            Ok(task)
        })
    }
}

struct Running {
    pool: Weak<Pool>,
    peer: String,
    lease_s: u32,
    requester: Requester,
    /// `None` once the task ended and needs no cancel.
    replies: Option<Pending>,
    task_id: String,
    key: RelaySigningKey,
    worker_key: [u8; KEY_LEN],
    left_out: Vec<String>,
    /// The digest and the refusal of each call that waits, by call id.
    calls: HashMap<String, (String, bool)>,
    /// The answers signed and not yet handed to the engine, which keeps them.
    signed: VecDeque<RemoteEvent>,
}

/// The event of one reply of the worker; `None` for one that says nothing to the engine.
fn event(
    reply: &Value,
    left_out: &[String],
    calls: &mut HashMap<String, (String, bool)>,
) -> Option<RemoteEvent> {
    if let Some(error) = reply.get("error").and_then(Value::as_str) {
        return Some(RemoteEvent::Failed(super::plain(error, 200)));
    }
    let event = &reply["event"];
    let text = |key: &str| event[key].as_str().unwrap_or_default().to_string();
    let arguments = || event["arguments"].clone();
    match event["kind"].as_str()? {
        "tool" => Some(RemoteEvent::Ran {
            tool: super::plain(&text("tool"), 100),
            arguments: arguments(),
        }),
        "permission_request" => {
            let (call_id, tool, arguments) = (text("call_id"), text("tool"), arguments());
            // Signed over what is judged here, never over what the worker says it is.
            let digest = approvals::digest(&tool, &arguments);
            let refused = if digest == text("digest") {
                approvals::judge(&tool, &arguments, left_out).err()
            } else {
                Some("the request does not match its digest".to_string())
            };
            calls.insert(call_id.clone(), (digest, refused.is_some()));
            Some(RemoteEvent::Permission {
                call_id,
                tool,
                arguments,
                refused,
            })
        }
        "tape" => Some(super::ratio_run::tape_event(event)),
        "tape_dropped" => Some(RemoteEvent::TapeDropped),
        "done" => Some(RemoteEvent::Done(text("text"))),
        "failed" => Some(RemoteEvent::Failed(super::plain(&text("error"), 500))),
        _ => None,
    }
}

impl Running {
    /// Notes that the worker was heard of, or lost, just now; whether the task is still its.
    fn heard(&self) -> bool {
        let task = PoolTaskRef {
            task_id: self.task_id.clone(),
            epoch: 0,
        };
        self.pool.upgrade().is_some_and(|pool| {
            super::lock(&pool.handoffs).frame(&self.peer, &task, Instant::now())
        })
    }

    fn ended(&self) {
        if let Some(pool) = self.pool.upgrade() {
            super::lock(&pool.handoffs).done(&self.task_id);
        }
    }
}

impl RemoteTask for Running {
    fn sent_as(&self) -> (String, u32) {
        (self.task_id.clone(), self.lease_s)
    }

    fn next(&mut self) -> RemoteFuture<'_, RemoteEvent> {
        Box::pin(async move {
            if let Some(signed) = self.signed.pop_front() {
                return signed;
            }
            loop {
                let Some(replies) = &mut self.replies else {
                    return RemoteEvent::Lost;
                };
                let Some(reply) = replies.next().await else {
                    // The worker's lease runs from no later than now.
                    self.heard();
                    return RemoteEvent::Lost;
                };
                // A frame of a task that is no longer this worker's is dropped.
                if !self.heard() {
                    continue;
                }
                if let Some(event) = event(&reply, &self.left_out, &mut self.calls) {
                    if matches!(event, RemoteEvent::Done(_) | RemoteEvent::Failed(_)) {
                        self.ended();
                    }
                    return event;
                }
            }
        })
    }

    fn decide<'a>(&'a mut self, call_id: &'a str, allow: bool) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let Some((digest, refused)) = self.calls.remove(call_id) else {
                return;
            };
            let mut decision = Decision {
                task_id: self.task_id.clone(),
                epoch: 0,
                call_id: call_id.to_string(),
                digest,
                allow: allow && !refused,
                signature: String::new(),
            };
            approvals::sign(&mut decision, &self.key, &self.worker_key);
            if let Ok(value) = serde_json::to_value(&decision) {
                self.signed.push_back(RemoteEvent::Signed {
                    call_id: decision.call_id.clone(),
                    decision: value,
                });
            }
            // A lost connection shows in `next`.
            let _ = self.requester.tell(json!({DECIDE: decision})).await;
        })
    }
}

/// The worker ends the task and removes its folder; without this its lease does.
impl Drop for Running {
    fn drop(&mut self) {
        cancel_there(self.requester.clone(), self.task_id.clone());
    }
}

/// A task sent to a worker and not yet handed to its caller.
struct CancelUnstarted(Option<(Requester, String)>);

impl Drop for CancelUnstarted {
    fn drop(&mut self) {
        if let Some((requester, task_id)) = self.0.take() {
            cancel_there(requester, task_id);
        }
    }
}

fn cancel_there(requester: Requester, task_id: String) {
    let cancel = PoolRequest::SessionCancel(PoolTaskRef { task_id, epoch: 0 });
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move {
            if let Ok(mut reply) = requester.send(&cancel).await {
                let _ = reply.next().await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    /// A stored value with no shape of a token is known only from the store: the offer must
    /// look for it, both in the filter and in the final scan.
    #[test]
    fn an_offer_leaves_out_a_stored_value_that_has_no_token_shape() {
        use imperium_config::DirectorySecrets;

        const STORED: &str = "internal value of the billing database";
        let root = tempfile::tempdir().unwrap();
        let (data, project) = (root.path().join("data"), root.path().join("project"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("settings.yaml"), format!("db: {STORED}\n")).unwrap();
        std::fs::write(project.join("kept.txt"), "kept\n").unwrap();
        for args in [
            &["init", "--quiet"][..],
            &["add", "-A"],
            &["commit", "--quiet", "-m", "one"],
        ] {
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(&project)
                .args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .status()
                .unwrap();
            assert!(done.success(), "git {args:?}");
        }
        // The directory store is read-only: its secrets are files somebody else put there.
        let folder = root.path().join("secrets");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("billing-db"), STORED).unwrap();
        let secrets = Arc::new(DirectorySecrets::new(folder));
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let paths = imperium_config::Paths::under(&root.path().join("home"));
        let daemon = DaemonState::with_secrets(paths, settings, None, secrets);
        let take = |unfiltered| {
            scanned_snapshot(
                &daemon,
                "s1",
                &snapshot::Options {
                    data: &data,
                    peer: "0123abcd",
                    project: &project,
                    writer: false,
                    keep: &BTreeSet::new(),
                    guarded: &|_| false,
                    known: &|_| false,
                    held: None,
                    cap: None,
                    unfiltered,
                },
            )
        };

        let prepared = take(false).unwrap();
        assert_eq!(prepared.sent, ["kept.txt"]);
        assert!(
            prepared
                .left_out
                .iter()
                .any(|left| left.path == "settings.yaml" && left.reason == "holds a secret"),
            "{:?}",
            prepared.left_out
        );
        assert!(take(true).is_err(), "the final scan did not look for it");
    }

    use super::*;

    fn request(command: &str, digest: Option<&str>) -> Value {
        let arguments = json!({"command": command});
        let digest = digest
            .map(str::to_string)
            .unwrap_or_else(|| approvals::digest("run_command", &arguments));
        json!({"id": 1, "event": {
            "kind": "permission_request", "call_id": "0-0", "tool": "run_command",
            "arguments": arguments, "digest": digest,
        }})
    }

    fn refusal(event: Option<RemoteEvent>) -> Option<String> {
        match event {
            Some(RemoteEvent::Permission { refused, .. }) => refused,
            other => panic!("not a request: {other:?}"),
        }
    }

    #[test]
    fn each_request_is_judged_on_its_own_arguments() {
        let left = vec![".env".to_string()];
        let mut calls = HashMap::new();
        let first = event(&request("cat a.rs", None), &left, &mut calls);
        assert_eq!(refusal(first), None);
        // The same call id naming another file is judged again, by what it names now.
        let second = event(&request("cat .env", None), &left, &mut calls);
        assert!(refusal(second).is_some());
        assert!(calls["0-0"].1);
        let forged = event(&request("cat a.rs", Some("other")), &left, &mut calls);
        assert!(refusal(forged).is_some());
    }

    #[tokio::test]
    async fn a_signed_answer_is_the_next_event_of_the_task() {
        let (requester, _outbox) = crate::pool::requests::pair();
        let mut running = Running {
            pool: Weak::new(),
            peer: "w".into(),
            lease_s: 1,
            requester,
            replies: None,
            task_id: "t".into(),
            key: RelaySigningKey::generate(),
            worker_key: [1; KEY_LEN],
            left_out: Vec::new(),
            calls: HashMap::from([("0-1".to_string(), ("digest".to_string(), false))]),
            signed: VecDeque::new(),
        };
        running.decide("0-1", true).await;
        match running.next().await {
            RemoteEvent::Signed { call_id, decision } => {
                assert_eq!(call_id, "0-1");
                assert_eq!(decision["allow"], true, "{decision}");
                assert!(!decision["signature"].as_str().unwrap().is_empty());
            }
            other => panic!("not the signed answer: {other:?}"),
        }
    }

    #[test]
    fn tape_lines_are_read_and_a_malformed_batch_gives_the_tape_up() {
        let mut calls = HashMap::new();
        let mut read = |body: Value| event(&json!({ "event": body }), &[], &mut calls);
        assert_eq!(
            read(json!({"kind": "tape", "from": 2, "lines": ["{}"]})),
            Some(RemoteEvent::Tape {
                from: 2,
                lines: vec!["{}".into()]
            })
        );
        for body in [
            json!({"kind": "tape", "from": -1, "lines": []}),
            json!({"kind": "tape", "from": 0, "lines": [1]}),
            json!({"kind": "tape_dropped"}),
        ] {
            assert_eq!(read(body), Some(RemoteEvent::TapeDropped));
        }
    }

    #[test]
    fn a_report_and_a_failure_are_read() {
        let mut calls = HashMap::new();
        let done = json!({"event": {"kind": "done", "text": "found"}});
        assert_eq!(
            event(&done, &[], &mut calls),
            Some(RemoteEvent::Done("found".into()))
        );
        let error = json!({"error": "busy"});
        assert_eq!(
            event(&error, &[], &mut calls),
            Some(RemoteEvent::Failed("busy".into()))
        );
    }
}
