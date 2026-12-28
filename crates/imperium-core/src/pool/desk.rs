//! What a paired computer that may send work here can ask over its channel: the scope `pool`.
//! These few requests are all there is. They are answered here, never by the daemon's own
//! dispatcher, and every other method is refused with `-32005`.

use std::sync::{Arc, Weak};
use std::time::Duration;

use imperium_protocol::jsonrpc::{ErrorObject, Notification, Request, RequestId, Response, codes};
use imperium_protocol::methods::{
    PoolRequest, PoolSessionStart, PoolUnavailable, PoolWorkerGpu, PoolWorkerLoad, PoolWorkerReport,
};
use imperium_protocol::{PROTOCOL_VERSION, ProtocolVersion};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::time::{Interval, MissedTickBehavior, interval};

use super::audit::Event;
use super::grants::Grants;
use super::infer::{self, Calls, DaemonRunner, ToSession};
use super::lease::Lease;
use super::requests::REPLY;
use super::result::Writer;
use super::session::{self, Attach, Place};
use super::{Pool, approvals, availability, cache, isolation, pairing};
use crate::DaemonState;
use crate::remote_tls::gate::Slot;

/// Who this computer is, what it has, and whether it takes work now.
const HELLO: &str = "pool.hello";
/// Answers with the number it is sent and whether this computer takes work now.
const HEARTBEAT: &str = "pool.heartbeat";
/// The status now, and a [`STATUS`] notice whenever it changes.
const STATUS_SUBSCRIBE: &str = "pool.status_subscribe";
const STATUS: &str = "pool.status";
/// The requests that will bring work. None is taken yet, whatever the status.
const WORK: [&str; 2] = ["pool.infer", "pool.session_start"];

/// How often a changed status is looked for.
const STATUS_EVERY: Duration = Duration::from_secs(2);

#[derive(Serialize)]
struct Hello {
    name: String,
    version: &'static str,
    protocol: ProtocolVersion,
    cpu_cores: usize,
    ram_mb: u64,
    #[serde(flatten)]
    status: Status,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
struct Status {
    load: &'static str,
    /// Why it takes no work now; `null` when it does.
    unavailable: Option<PoolUnavailable>,
}

#[derive(Deserialize)]
struct Heartbeat {
    seq: u64,
}

fn status_of(daemon: &Weak<DaemonState>, pool: &Pool) -> Status {
    match daemon.upgrade() {
        Some(daemon) => Status {
            load: daemon.load_view().level().label(),
            unavailable: availability::unavailable(&daemon, &pool.worker),
        },
        None => Status {
            load: imperium_api::Load::default().label(),
            unavailable: Some(PoolUnavailable::Off),
        },
    }
}

/// The snapshot requests of the paired computer `peer`, answered from its own cache. An upload
/// is refused while this computer takes no work; asking and forgetting are not.
fn snapshot_files(daemon: Weak<DaemonState>, pool: Arc<Pool>, peer: String) -> infer::Files {
    Arc::new(move |request| {
        let Some(daemon) = daemon.upgrade() else {
            return Err("this computer is stopping".to_string());
        };
        if matches!(request, PoolRequest::SnapshotPut(_))
            && let Some(reason) = availability::unavailable(&daemon, &pool.worker)
        {
            return Err(words(reason).to_string());
        }
        let settings = daemon.settings();
        let limits = cache::Limits {
            upload: settings.pool.worker.max_upload_mb.saturating_mul(1 << 20),
            cache: settings.pool.worker.cache_max_mb.saturating_mul(1 << 20),
        };
        cache::Cache::new(daemon.data_dir(), limits).answer(&peer, request)
    })
}

/// The pool sessions of the paired computer `peer`. They are held by the pool, not by the
/// channel, so a re-attach finds them.
fn sessions_of(
    daemon: Weak<DaemonState>,
    pool: Arc<Pool>,
    peer: String,
    slots: Arc<Semaphore>,
) -> infer::Sessions {
    Arc::new(move |message| match message {
        // Only an answer signed by the key this computer's peer told counts.
        ToSession::Decide(decision) => {
            if let Ok(decision) = serde_json::from_value::<approvals::Decision>(decision)
                && let Some(daemon) = daemon.upgrade()
                && let Some(key) = pool.peers.approval_key(&peer)
                && let Ok(own) = pool.key(daemon.secrets().as_ref())
                && approvals::signed(&decision, &key, &own.public().0)
            {
                pool.sessions.decide(&peer, &decision);
            }
        }
        ToSession::Key(key) => {
            if let Err(error) = pool.peers.set_approval_key(&peer, &key) {
                tracing::warn!(%error, "a pool computer's approval key could not be kept");
            }
        }
        ToSession::Request {
            id,
            request,
            out,
            heard,
        } => match *request {
            PoolRequest::SessionStart(start) => {
                let attach = Attach { id, out, heard };
                let (daemon, pool) = (Weak::clone(&daemon), Arc::clone(&pool));
                let (peer, slots) = (peer.clone(), Arc::clone(&slots));
                // Noted here, in the order the frames came, so a later cancel is not lost.
                let preparing = pool.sessions.prepare(&peer, &start.task_id, start.epoch);
                tokio::spawn(async move {
                    let _preparing = preparing;
                    let out = attach.out.clone();
                    if let Err(error) = begin(daemon, pool, peer, slots, start, attach).await {
                        let _ = out.send(json!({REPLY: {"id": id, "error": error}}));
                    }
                });
            }
            PoolRequest::SessionCancel(task) => {
                pool.sessions.cancel(&peer, &task.task_id);
                let _ = out.send(json!({REPLY: {"id": id, "result": {}}}));
            }
            PoolRequest::Forget(task) => pool.sessions.forget(&peer, &task),
            _ => {}
        },
    })
}

/// Attaches to the task, or prepares its folder and starts it.
async fn begin(
    daemon: Weak<DaemonState>,
    pool: Arc<Pool>,
    peer: String,
    slots: Arc<Semaphore>,
    mut start: PoolSessionStart,
    attach: Attach,
) -> Result<(), String> {
    session::check(&start)?;
    if pool.sessions.reattach(&peer, &start, &attach)? {
        return Ok(());
    }
    let weak = daemon;
    let daemon = weak.upgrade().ok_or("this computer is stopping")?;
    super::ratio_run::check(&daemon.settings(), pool.ratio_resume_on(), &mut start)?;
    if let Some(reason) = availability::unavailable(&daemon, &pool.worker) {
        return Err(words(reason).to_string());
    }
    let offered = infer::offered(&daemon);
    let model = match &start.model {
        Some(model) if offered.contains(model) => model.clone(),
        Some(_) => return Err("this computer does not offer that model".into()),
        None => offered
            .first()
            .cloned()
            .ok_or("this computer offers no model")?,
    };
    let settings = daemon.settings();
    let worker = &settings.pool.worker;
    let lease = Lease {
        lease: Duration::from_secs(worker.lease_s.max(1)),
        orphan: Duration::from_secs(worker.orphan_s),
    };
    let limits = cache::Limits {
        upload: worker.max_upload_mb.saturating_mul(1 << 20),
        cache: worker.cache_max_mb.saturating_mul(1 << 20),
    };
    let data = daemon.data_dir().to_path_buf();
    let runtime = settings.isolation.container_runtime.clone();
    let image = settings.isolation.container_image.clone();
    let (owner, asked) = (peer.clone(), start.clone());
    let walk_timeout = Duration::from_secs(worker.walk_timeout_s.max(1));
    let place = tokio::task::spawn_blocking(move || {
        let (run, root) = session::run_folder()?;
        // Refused before anything is checked out.
        let isolation = isolation::find(&runtime, &image, &root)?;
        let paths = run.paths().clone();
        let git_dir = cache::Cache::new(&data, limits).checkout(
            &owner,
            &asked.project_id,
            asked.commit.as_deref(),
            &asked.task_id,
            &paths.workspace,
        )?;
        // Until a `Place` owns the git folder, a failure removes it here.
        let unowned = git_dir.clone();
        let made = (move || -> Result<Place, String> {
            let workspace = paths.workspace.clone();
            let grants = Arc::new(Grants::default());
            grants.set(&asked.grants)?;
            let writer = match (&git_dir, &asked.commit) {
                (Some(git_dir), Some(commit)) if asked.writer => {
                    let writer = Writer::open(git_dir, &paths.folder, &asked.task_id, commit)?;
                    Some(tokio::sync::Mutex::new(writer))
                }
                _ => None,
            };
            let commands =
                isolation.commands(paths, &asked.task_id, Arc::clone(&grants), writer.is_some())?;
            Ok(Place {
                workspace,
                commands,
                git_dir,
                run: Some(run),
                grants,
                writer,
                walk_timeout,
            })
        })();
        if made.is_err()
            && let Some(dir) = &unowned
        {
            let _ = std::fs::remove_dir_all(dir);
        }
        made
    })
    .await
    .map_err(|_| "the task could not be prepared".to_string())??;
    let runner = Arc::new(DaemonRunner {
        daemon: weak,
        pool: Arc::downgrade(&pool),
        slots,
    });
    let names = place.grants.names();
    if !names.is_empty() {
        let note = format!("from {peer}: {}", names.join(", "));
        pool.audit.record(Event::SecretsReceived, None, Some(&note));
    }
    pool.sessions
        .start(&peer, start, model, lease, place, runner, attach)
}

/// Who this computer is, what it has, and whether it takes work now.
fn hello_of(daemon: &Weak<DaemonState>, pool: &Pool) -> Hello {
    let ram = sysinfo::System::new().map_or(0, |mut system| {
        system.refresh_memory();
        system.total_memory()
    });
    Hello {
        name: pairing::own_name(),
        version: crate::BUILD_VERSION,
        protocol: PROTOCOL_VERSION,
        cpu_cores: std::thread::available_parallelism().map_or(1, usize::from),
        ram_mb: ram / (1024 * 1024),
        status: status_of(daemon, pool),
    }
}

/// What [`Desk::report`] reads.
fn report_of(weak: &Weak<DaemonState>, pool: &Pool) -> Option<PoolWorkerReport> {
    let daemon = weak.upgrade()?;
    let hello = hello_of(weak, pool);
    let hardware = daemon.local_runtime().map(|local| local.hardware());
    let offered_models = infer::offered(&daemon);
    let local = daemon.local_runtime().map(|local| &local.supervisor);
    let models = offered_models
        .iter()
        .filter(|model| {
            local.is_some_and(|local| {
                imperium_api::LocalModels::slots_in_use(&**local, model).is_some()
            })
        })
        .cloned()
        .collect();
    Some(PoolWorkerReport {
        cpu: std::env::consts::ARCH.to_string(),
        cpu_cores: u32::try_from(hello.cpu_cores).unwrap_or(u32::MAX),
        memory_mb: hello.ram_mb,
        gpus: hardware
            .iter()
            .flat_map(|hardware| &hardware.gpus)
            .map(|gpu| PoolWorkerGpu {
                name: gpu.name.clone(),
                memory_mb: gpu.vram_total_bytes / (1024 * 1024),
            })
            .collect(),
        models,
        load: if hello.status.unavailable == Some(PoolUnavailable::Busy) {
            PoolWorkerLoad::Busy
        } else {
            PoolWorkerLoad::Quiet
        },
        available: hello.status.unavailable.is_none(),
        reason: hello.status.unavailable.map(|reason| {
            // Which of the user's own uses it is, where that is why.
            match availability::user_activity(&daemon) {
                Some(activity) if reason == PoolUnavailable::Busy => activity.words(),
                _ => words(reason),
            }
            .to_string()
        }),
        offered_models,
        free_vram_mb: hardware.map(|hardware| hardware.vram_free_bytes() / (1024 * 1024)),
        profiles: super::ratio_run::reported(&daemon, pool),
    })
}

/// One paired computer's side of the scope, for as long as its channel is open.
pub(super) struct Desk {
    daemon: Weak<DaemonState>,
    pool: Arc<Pool>,
    changes: Interval,
    /// The model calls it runs for the other computer.
    pub(super) calls: Calls,
    /// The status it was told last, once it subscribed.
    told: Option<Status>,
    /// The connection's place in the listener, held until the channel ends.
    _slot: Option<Arc<Slot>>,
}

impl Desk {
    pub(super) fn new(
        daemon: Weak<DaemonState>,
        pool: Arc<Pool>,
        slot: Option<Arc<Slot>>,
        peer: String,
    ) -> Self {
        let mut changes = interval(STATUS_EVERY);
        changes.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let settings = daemon.upgrade().map(|daemon| daemon.settings());
        let worker = settings.as_ref().map(|settings| &settings.pool.worker);
        let slots = pool.infer_slots.get_or_init(|| {
            let at_once = worker.map_or(2, |worker| worker.max_concurrent).max(1);
            Arc::new(Semaphore::new(at_once as usize))
        });
        let lease = worker.map_or(30, |worker| worker.lease_s).max(1);
        let runner = DaemonRunner {
            daemon: Weak::clone(&daemon),
            pool: Arc::downgrade(&pool),
            slots: Arc::clone(slots),
        };
        let sessions = sessions_of(
            Weak::clone(&daemon),
            Arc::clone(&pool),
            peer.clone(),
            Arc::clone(slots),
        );
        let files = snapshot_files(Weak::clone(&daemon), Arc::clone(&pool), peer);
        Desk {
            calls: Calls::new(Arc::new(runner), Duration::from_secs(lease))
                .with_files(files)
                .with_sessions(sessions),
            daemon,
            pool,
            changes,
            told: None,
            _slot: slot,
        }
    }

    fn status(&self) -> Status {
        status_of(&self.daemon, &self.pool)
    }

    fn hello(&self) -> Hello {
        hello_of(&self.daemon, &self.pool)
    }

    /// The answer to the JSON-RPC `message` of the other computer.
    pub(super) fn answer(&mut self, message: Value) -> Value {
        let id = message
            .get("id")
            .and_then(|id| serde_json::from_value::<RequestId>(id.clone()).ok());
        let response = match serde_json::from_value::<Request>(message) {
            Ok(request) => match self.run(&request.method, request.params) {
                Ok(result) => Response::success(request.id, result),
                Err(error) => Response::failure(Some(request.id), error),
            },
            Err(error) => {
                let message = format!("invalid request: {error}");
                Response::failure(id, ErrorObject::new(codes::INVALID_REQUEST, message))
            }
        };
        json!(response)
    }

    fn run(&mut self, method: &str, params: Option<Value>) -> Result<Value, ErrorObject> {
        match method {
            HELLO => Ok(json!(self.hello())),
            HEARTBEAT => {
                let beat: Heartbeat =
                    serde_json::from_value(params.unwrap_or_default()).map_err(|error| {
                        let message = format!("invalid params for {method}: {error}");
                        ErrorObject::new(codes::INVALID_PARAMS, message)
                    })?;
                Ok(json!({"seq": beat.seq, "unavailable": self.status().unavailable}))
            }
            STATUS_SUBSCRIBE => {
                let status = self.status();
                self.told = Some(status);
                Ok(json!(status))
            }
            method if WORK.contains(&method) => Err(refuse_work(method, self.status())),
            method => Err(ErrorObject::new(
                codes::FORBIDDEN,
                format!("{method} is not allowed for a paired computer"),
            )),
        }
    }

    /// Reads what this computer reports of itself to one that sends it work. It is to be run where
    /// it may block: the first one of a process compiles the shipped profiles.
    pub(super) fn report(
        &self,
    ) -> impl FnOnce() -> Option<PoolWorkerReport> + Send + 'static + use<> {
        let (daemon, pool) = (Weak::clone(&self.daemon), Arc::clone(&self.pool));
        move || report_of(&daemon, &pool)
    }

    /// The next notice or reply to the other computer.
    async fn news(&mut self) -> Value {
        tokio::select! {
            reply = self.calls.reply() => reply,
            status = Self::status_news(
                &mut self.changes,
                &mut self.told,
                &self.daemon,
                &self.pool,
            ) => status,
        }
    }

    /// The next status notice: waits for ever until the other computer subscribed.
    async fn status_news(
        changes: &mut Interval,
        told_slot: &mut Option<Status>,
        daemon: &Weak<DaemonState>,
        pool: &Pool,
    ) -> Value {
        let Some(told) = *told_slot else {
            return std::future::pending().await;
        };
        loop {
            changes.tick().await;
            let now = status_of(daemon, pool);
            if now != told {
                *told_slot = Some(now);
                return json!(Notification::new(STATUS, json!(now)));
            }
        }
    }
}

/// [`Desk::news`] of the desk, if there is one.
pub(super) async fn notice(desk: &mut Option<Desk>) -> Value {
    match desk {
        Some(desk) => desk.news().await,
        None => std::future::pending().await,
    }
}

fn refuse_work(method: &str, status: Status) -> ErrorObject {
    match status.unavailable {
        Some(reason) => ErrorObject {
            data: Some(json!({"reason": reason})),
            ..ErrorObject::new(
                codes::POOL_UNAVAILABLE,
                format!("this computer takes no work now: {}", words(reason)),
            )
        },
        None => ErrorObject::new(
            codes::METHOD_NOT_FOUND,
            format!("this version of Imperium takes no {method} yet"),
        ),
    }
}

fn words(reason: PoolUnavailable) -> &'static str {
    match reason {
        PoolUnavailable::Off => "worker mode is off",
        PoolUnavailable::Paused => "its user paused it",
        PoolUnavailable::Busy => "it is busy with its user's own work",
        PoolUnavailable::OnBattery => "it runs on battery",
        PoolUnavailable::PowerUnknown => "it cannot tell whether it runs on battery",
    }
}
