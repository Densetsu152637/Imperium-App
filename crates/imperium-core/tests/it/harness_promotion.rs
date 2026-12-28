//! Promotion is the user's act only: a connection that is not the user's own process on the
//! local socket (loopback TCP, a forwarded client) is refused every promoting call.
//! This file must not treat every caller as the user.

use crate::common::rpc::reply_message_60 as rpc;

use std::sync::Arc;

use imperium_core::Connection;
use serde_json::json;

#[tokio::test]
async fn a_connection_off_the_local_socket_cannot_promote_or_revert() {
    let home = tempfile::tempdir().unwrap();
    let state = crate::common::config::configured_daemon(
        home.path(),
        "[workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = true\n",
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    let mut remote = Connection::new(Arc::clone(&state));
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 103}}});
    remote.handle_text(&hello.to_string());
    let candidate = json!({"candidate": "c"});
    let range = json!({"package": "user:consul", "knob": "turns", "values": ["3"]});
    for (method, params) in [
        (
            "harnesses.promote_challenge",
            json!({"candidate": candidate}),
        ),
        (
            "harnesses.promote",
            json!({"candidate": candidate, "challenge": "x"}),
        ),
        (
            "harnesses.range_grant",
            json!({"candidate": candidate, "range": range, "challenge": "x"}),
        ),
        (
            "harnesses.range_revoke",
            json!({"package": "user:consul", "knob": "turns"}),
        ),
        ("harnesses.revert", json!({"package": "user:consul"})),
    ] {
        let refused = rpc(&mut remote, method, params)
            .await
            .expect_err("refused off the local socket");
        let refused = format!("{refused:?}");
        assert!(refused.contains("local socket"), "{method}: {refused}");
    }
}
