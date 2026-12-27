//! What a paired computer that may send work here can ask over its channel: the scope `pool`.
//! These few requests are all there is. They are answered here, never by the daemon's own
//! dispatcher, and every other method is refused with `-32005`.

use std::sync::{Arc, Weak};
use std::time::Duration;

use imperium_protocol::jsonrpc::{ErrorObject, Notification, Request, RequestId, Response, codes};
use imperium_protocol::methods::PoolUnavailable;
use imperium_protocol::{PROTOCOL_VERSION, ProtocolVersion};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Interval, MissedTickBehavior, interval};

use super::{Pool, availability, pairing};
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

/// One paired computer's side of the scope, for as long as its channel is open.
pub(super) struct Desk {
    daemon: Weak<DaemonState>,
    pool: Arc<Pool>,
    changes: Interval,
    /// The status it was told last, once it subscribed.
    told: Option<Status>,
    /// The connection's place in the listener, held until the channel ends.
    _slot: Option<Arc<Slot>>,
}

impl Desk {
    pub(super) fn new(daemon: Weak<DaemonState>, pool: Arc<Pool>, slot: Option<Arc<Slot>>) -> Self {
        let mut changes = interval(STATUS_EVERY);
        changes.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Desk {
            daemon,
            pool,
            changes,
            told: None,
            _slot: slot,
        }
    }

    fn status(&self) -> Status {
        match self.daemon.upgrade() {
            Some(daemon) => Status {
                load: daemon.load_view().level().label(),
                unavailable: availability::unavailable(&daemon, &self.pool.worker),
            },
            None => Status {
                load: imperium_api::Load::default().label(),
                unavailable: Some(PoolUnavailable::Off),
            },
        }
    }

    fn hello(&self) -> Hello {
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
            status: self.status(),
        }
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

    /// The next notice: waits for ever until the other computer subscribed.
    async fn news(&mut self) -> Value {
        let Some(told) = self.told else {
            return std::future::pending().await;
        };
        loop {
            self.changes.tick().await;
            let now = self.status();
            if now != told {
                self.told = Some(now);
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
