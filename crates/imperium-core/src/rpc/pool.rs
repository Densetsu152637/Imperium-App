//! The user's own `pool.*` calls (`crate::pool`). What a paired computer may ask is not here but in
//! `crate::pool`'s desk: it never reaches this dispatcher.

use std::net::SocketAddr;

use imperium_protocol::methods::{
    Accepted, PoolAudit, PoolAuditParams, PoolAuditResult, PoolDispatchDecide,
    PoolDispatchDecideParams, PoolDispatchPreviewGet, PoolDispatchPreviewParams,
    PoolDispatchPreviewResult, PoolPairAccept, PoolPairAcceptResult, PoolPairBegin,
    PoolPairBeginResult, PoolPeers, PoolPeersParams, PoolPeersResult, PoolRevoke, PoolRevokeResult,
    PoolStatus, PoolStatusParams, PoolStatusResult, PoolWorkerEnable, PoolWorkerPause,
    PoolWorkerStatus, PoolWorkerStatusParams,
};

use super::*;
use crate::pool::{self, PoolError};

fn refused(error: PoolError) -> ErrorObject {
    let code = if error.is_the_callers() {
        codes::INVALID_PARAMS
    } else {
        codes::INTERNAL_ERROR
    };
    ErrorObject::new(code, error.to_string())
}

/// The address and port in `listen`, when it was given.
fn address(listen: Option<String>) -> Result<Option<SocketAddr>, ErrorObject> {
    listen
        .map(|listen| listen.trim().parse())
        .transpose()
        .map_err(|_| {
            let message = "listen is not an address and port such as 192.168.1.20:7700";
            ErrorObject::new(codes::INVALID_PARAMS, message)
        })
}

impl Connection {
    /// The `pool.*` methods: `None` for any other. Each says who may send work to this machine or
    /// take it from here, or lists that, so each is the user's own call ([`Self::user_only`]).
    pub(super) fn dispatch_pool(&self, c: &mut Dispatch<'_>) -> Option<Result<Value, ErrorObject>> {
        let state = Arc::clone(&self.state);
        Some(match c.method {
            PoolPairBegin::NAME => {
                call_later::<PoolPairBegin, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only("pair a computer");
                    async move {
                        admitted?;
                        let listen = address(params.listen)?;
                        let code = pool::begin(&state, listen, pool::CODE_LIFETIME)
                            .await
                            .map_err(refused)?;
                        Ok(PoolPairBeginResult {
                            code: code.to_string(),
                            expires_in_s: pool::CODE_LIFETIME.as_secs(),
                            addresses: code.addresses.iter().map(ToString::to_string).collect(),
                        })
                    }
                })
            }
            PoolPairAccept::NAME => {
                call_later::<PoolPairAccept, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only("pair a computer");
                    async move {
                        admitted?;
                        let peer = pool::accept(&state, &params.code).await.map_err(refused)?;
                        Ok(PoolPairAcceptResult { peer })
                    }
                })
            }
            PoolPeers::NAME => call::<PoolPeers>(c.params.take(), |_: PoolPeersParams| {
                self.user_only("list the paired computers")?;
                let pool = pool::of(&state).map_err(refused)?;
                Ok(PoolPeersResult {
                    peers: pool.peers(),
                    pairing_open: pool.pairing_open(),
                    self_id: None,
                    self_name: None,
                })
            }),
            PoolStatus::NAME => call::<PoolStatus>(c.params.take(), |_: PoolStatusParams| {
                self.user_only("see the computers this one sends work to")?;
                let pool = pool::of(&state).map_err(refused)?;
                Ok(PoolStatusResult {
                    workers: pool.workers(),
                })
            }),
            PoolRevoke::NAME => call_later::<PoolRevoke, _>(c.params.take(), c.later, |params| {
                let admitted = self.user_only("unpair a computer");
                async move {
                    admitted?;
                    let pool = pool::of(&state).map_err(refused)?;
                    let revoked = pool
                        .revoke(&params.id, params.right)
                        .await
                        .map_err(refused)?;
                    Ok(PoolRevokeResult {
                        found: revoked.found,
                        peer_told: revoked.peer_told,
                    })
                }
            }),
            PoolWorkerEnable::NAME => {
                call_later::<PoolWorkerEnable, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only("turn worker mode on or off");
                    async move {
                        admitted?;
                        let listen = address(params.listen)?;
                        pool::enable(&state, params.enabled, listen, params.on_battery)
                            .await
                            .map_err(refused)
                    }
                })
            }
            PoolWorkerPause::NAME => {
                call_later::<PoolWorkerPause, _>(c.params.take(), c.later, |params| {
                    let admitted = self.user_only("pause worker mode");
                    async move {
                        admitted?;
                        pool::pause(&state, params.paused).await.map_err(refused)
                    }
                })
            }
            PoolWorkerStatus::NAME => {
                call::<PoolWorkerStatus>(c.params.take(), |_: PoolWorkerStatusParams| {
                    self.user_only("see worker mode")?;
                    pool::status(&state).map_err(refused)
                })
            }
            PoolAudit::NAME => call::<PoolAudit>(c.params.take(), |params: PoolAuditParams| {
                self.user_only("read the pool's audit log")?;
                let pool = pool::of(&state).map_err(refused)?;
                let entries = pool
                    .audit_entries(params.before, params.limit)
                    .map_err(|error| {
                        let message = format!("the pool's audit log could not be read: {error}");
                        ErrorObject::new(codes::INTERNAL_ERROR, message)
                    })?;
                Ok(PoolAuditResult { entries })
            }),
            // Nothing queues a preview yet, so none waits and there is none to answer.
            PoolDispatchPreviewGet::NAME => {
                call::<PoolDispatchPreviewGet>(c.params.take(), |_: PoolDispatchPreviewParams| {
                    self.user_only("see what would be sent to a pool worker")?;
                    Ok(PoolDispatchPreviewResult::default())
                })
            }
            PoolDispatchDecide::NAME => {
                call::<PoolDispatchDecide>(c.params.take(), |_: PoolDispatchDecideParams| {
                    self.user_only("answer what would be sent to a pool worker")?;
                    let message = "no dispatch preview with that id is waiting";
                    Err::<Accepted, _>(ErrorObject::new(codes::INVALID_PARAMS, message))
                })
            }
            _ => return None,
        })
    }
}
