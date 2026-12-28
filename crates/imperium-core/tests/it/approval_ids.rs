//! Approval numbers across a restart of the daemon: an answer reaches only the request it was
//! given for, and the numbers stay short.

use crate::common::rpc::immediate_result_id_1 as call;

use std::path::Path;
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::codes;
use serde_json::json;

fn daemon(home: &Path) -> Arc<DaemonState> {
    let settings = crate::common::config::default_settings();
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

/// The user's own client and a paired phone, both of the protocol version before this one.
fn clients(state: &Arc<DaemonState>) -> [(&'static str, Connection); 2] {
    let phone = vec!["system.handshake", "approvals.list", "approvals.respond"];
    let mut clients = [
        (
            "user",
            Connection::new(Arc::clone(state)).as_desktop_app_for_tests(),
        ),
        ("phone", Connection::restricted(Arc::clone(state), phone)),
    ];
    let previous = json!({"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor - 1});
    for (_, client) in &mut clients {
        let hello = json!({"client": {"name": "test", "version": "0"}, "protocol": previous});
        call(client, "system.handshake", hello).unwrap();
    }
    clients
}

fn refused(client: &mut Connection, who: &str, id: u64) {
    for approve in [true, false] {
        let error = call(
            client,
            "approvals.respond",
            json!({"id": id, "approve": approve}),
        )
        .expect_err("the request ended with its run");
        assert_eq!(error.code, codes::INVALID_PARAMS, "{who}");
        assert!(
            error.message.contains("no longer waits")
                && error.message.contains("list the approvals again"),
            "{who}: {}",
            error.message
        );
    }
}

#[tokio::test]
async fn an_answer_from_before_a_restart_is_refused_and_the_new_request_still_waits() {
    let home = tempfile::tempdir().unwrap();
    let first = daemon(home.path());
    let (old, _answer) =
        first
            .approvals()
            .request_with_id(&first, "push", "the first request".into());
    drop(first);

    let second = daemon(home.path());
    for (who, mut client) in clients(&second) {
        // Also before the new run has asked anything.
        refused(&mut client, who, old);
        let (new, mut answer) =
            second
                .approvals()
                .request_with_id(&second, "push", "another request".into());
        assert!(new > old, "{new} after {old}");
        refused(&mut client, who, old);
        assert!(answer.try_recv().is_err(), "{who}: the new request waits");

        // The number that the list shows answers it.
        let listed = call(&mut client, "approvals.list", json!({})).unwrap();
        assert_eq!(listed["approvals"][0]["id"], new, "{who}");
        let taken = call(
            &mut client,
            "approvals.respond",
            json!({"id": new, "approve": true}),
        )
        .unwrap();
        assert_eq!(taken["found"], true, "{who}");
        assert_eq!(answer.try_recv(), Ok(true), "{who}");
        // Answered in this run: the reply that older clients know.
        let again = call(
            &mut client,
            "approvals.respond",
            json!({"id": new, "approve": true}),
        )
        .unwrap();
        assert_eq!(again["found"], false, "{who}");
    }
}

#[tokio::test]
async fn numbers_count_up_by_one_across_restarts_and_stay_short() {
    let home = tempfile::tempdir().unwrap();
    let mut numbers = Vec::new();
    for _ in 0..3 {
        let state = daemon(home.path());
        for _ in 0..2 {
            let (id, _answer) = state
                .approvals()
                .request_with_id(&state, "push", "p".into());
            numbers.push(id);
        }
    }
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{numbers:?}"
    );
    assert!(numbers.iter().all(|id| *id < 100_000), "{numbers:?}");
}

#[tokio::test]
async fn a_number_from_a_version_that_counted_from_one_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let (_, mut answer) =
        state
            .approvals()
            .request_with_id(&state, "push", "the first request".into());
    for (who, mut client) in clients(&state) {
        refused(&mut client, who, 1);
    }
    assert!(answer.try_recv().is_err(), "the request still waits");
}
