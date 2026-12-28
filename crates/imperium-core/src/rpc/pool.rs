//! The user's own `pool.*` calls (`crate::pool`). What a paired computer may ask is not here but in
//! `crate::pool`'s desk: it never reaches this dispatcher.

use std::net::SocketAddr;

use imperium_protocol::methods::{
    Accepted, PoolAudit, PoolAuditParams, PoolAuditResult, PoolDispatchDecide,
    PoolDispatchDecideParams, PoolDispatchPreviewGet, PoolDispatchPreviewParams,
    PoolDispatchPreviewResult, PoolPairAccept, PoolPairAcceptResult, PoolPairBegin,
    PoolPairBeginResult, PoolPeers, PoolPeersParams, PoolPeersResult, PoolRelaySet,
    PoolRelaySetParams, PoolRelayState, PoolRelayStatus, PoolRelayStatusParams, PoolRevoke,
    PoolRevokeResult, PoolStatus, PoolStatusParams, PoolStatusResult, PoolWorkerEnable,
    PoolWorkerPause, PoolWorkerStatus, PoolWorkerStatusParams,
};

use super::access::not_built;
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

/// The relay switch and its state; `None` when the pool was built without the relay.
fn relay_state(state: &DaemonState, pool: &pool::Pool) -> Option<PoolRelayState> {
    #[cfg(feature = "pool-relay")]
    if pool.relay_in_this_build() {
        return Some(pool::relay::state_of(state, pool));
    }
    #[cfg(not(feature = "pool-relay"))]
    let _ = (state, pool);
    None
}

fn set_relay(
    state: &DaemonState,
    pool: &Arc<pool::Pool>,
    on: bool,
) -> Result<PoolRelayState, ErrorObject> {
    #[cfg(feature = "pool-relay")]
    if pool.relay_in_this_build() {
        return pool::relay::switch(state, pool, on);
    }
    #[cfg(not(feature = "pool-relay"))]
    let _ = (state, pool, on);
    Err(not_built(PoolRelaySet::NAME))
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
                    relay: relay_state(&state, &pool),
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
            PoolRelaySet::NAME => {
                call::<PoolRelaySet>(c.params.take(), |params: PoolRelaySetParams| {
                    self.user_only("turn the pool's relay on or off")?;
                    let pool = pool::of(&state).map_err(refused)?;
                    set_relay(&state, &pool, params.on)
                })
            }
            PoolRelayStatus::NAME => {
                call::<PoolRelayStatus>(c.params.take(), |_: PoolRelayStatusParams| {
                    self.user_only("see the pool's relay switch")?;
                    let pool = pool::of(&state).map_err(refused)?;
                    relay_state(&state, &pool).ok_or_else(|| not_built(PoolRelayStatus::NAME))
                })
            }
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

#[cfg(test)]
mod tests {
    use imperium_config::{Config, Layer, Paths};
    use imperium_protocol::jsonrpc::Outcome;
    use imperium_protocol::methods::Method;

    use super::*;

    fn daemon(home: &std::path::Path) -> Arc<DaemonState> {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        DaemonState::new(Paths::under(home), settings, None)
    }

    #[test]
    fn the_relay_calls_are_not_available_with_the_relay_left_out() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        pool::of(&state).unwrap().leave_out_the_relay();
        let mut connection = Connection::new(Arc::clone(&state)).as_desktop_app_for_tests();
        let mut send = |id: i64, method: &str, params: Value| {
            let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            connection
                .handle_text(&request.to_string())
                .response
                .expect("an immediate reply")
                .outcome
        };
        send(
            1,
            Handshake::NAME,
            json!({
                "client": {"name": "test", "version": "0"},
                "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
            }),
        );
        for (method, params) in [
            (PoolRelaySet::NAME, json!({"on": true})),
            (PoolRelayStatus::NAME, json!({})),
        ] {
            let Outcome::Error(error) = send(2, method, params) else {
                panic!("{method} was answered");
            };
            assert_eq!(error.code, codes::METHOD_NOT_FOUND, "{method}");
            assert_eq!(
                error.message,
                format!("{method} is not available in this build")
            );
        }
        let Outcome::Success(status) = send(3, PoolStatus::NAME, json!({})) else {
            panic!("pool.status was refused");
        };
        assert!(status.get("relay").is_none(), "{status}");
        assert!(!state.data_dir().join("remote").exists());
    }

    #[test]
    fn the_relay_of_one_pool_can_be_left_out_without_touching_another() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (one, two) = (daemon(one.path()), daemon(two.path()));
        let (first, second) = (pool::of(&one).unwrap(), pool::of(&two).unwrap());
        assert_eq!(first.relay_in_this_build(), cfg!(feature = "pool-relay"));
        first.leave_out_the_relay();
        assert!(!first.relay_in_this_build());
        assert_eq!(second.relay_in_this_build(), cfg!(feature = "pool-relay"));
    }
}
