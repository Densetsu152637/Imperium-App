use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState, Handled};
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, Response};
use serde_json::{Value, json};

/// Dispatch a request while leaving the test free to inspect immediate and deferred replies.
pub(crate) fn request(
    connection: &mut Connection,
    id: i64,
    method: &str,
    params: Value,
) -> Handled {
    let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    connection.handle_text(&frame.to_string())
}

/// Call with the given id and allow 20 seconds for a deferred reply.
pub(crate) async fn response_20(
    connection: &mut Connection,
    id: i64,
    method: &str,
    params: Value,
) -> Response {
    let handled = request(connection, id, method, params);
    match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(20), deferred)
            .await
            .expect("an answer within 20 s"),
        (None, None) => panic!("no reply"),
    }
}

/// Call with id 5 and allow 20 seconds for a deferred reply.
pub(crate) async fn response_id_5(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Response {
    response_20(connection, 5, method, params).await
}

/// Read an immediate successful reply, failing the test on RPC error.
pub(crate) fn immediate_value(
    connection: &mut Connection,
    id: i64,
    method: &str,
    params: Value,
) -> Value {
    let handled = request(connection, id, method, params);
    let Some(Response { outcome, .. }) = handled.response else {
        panic!("no immediate reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{method}: {error:?}"),
    }
}

/// Extract the successful value from a reply.
pub(crate) fn result(response: Response) -> Value {
    match response.outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{error:?}"),
    }
}

/// Extract the code from an expected error reply.
pub(crate) fn error_code(response: Response) -> i32 {
    match response.outcome {
        Outcome::Error(error) => error.code,
        Outcome::Result(value) => panic!("expected an error, got {value}"),
    }
}

/// Call with id 1 and allow 30 seconds for a deferred reply, retaining RPC error messages.
pub(crate) async fn reply_message_30(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let handled = request(connection, 1, method, params);
    reply_message(handled, method, 30, "a reply within 30 s").await
}

/// Call with id 1 and allow 60 seconds for a deferred reply, retaining RPC error messages.
pub(crate) async fn reply_message_60(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let handled = request(connection, 1, method, params);
    reply_message(handled, method, 60, "the reply arrives").await
}

async fn reply_message(
    handled: Handled,
    method: &str,
    timeout_secs: u64,
    timeout_message: &str,
) -> Result<Value, String> {
    let response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(timeout_secs), deferred)
            .await
            .expect(timeout_message),
        (None, None) => panic!("no reply to {method}"),
    };
    match response.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}

/// Read an immediate reply preserving the full RPC error.
pub(crate) fn immediate_result(
    connection: &mut Connection,
    id: i64,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let handled = request(connection, id, method, params);
    let Some(Response { outcome, .. }) = handled.response else {
        panic!("no immediate reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error),
    }
}

/// Read an immediate reply with id 1, preserving the full RPC error.
pub(crate) fn immediate_result_id_1(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let handled = request(connection, 1, method, params);
    match handled.response.expect("an immediate reply").outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error),
    }
}

/// Read an immediate successful reply with id 1.
pub(crate) fn immediate_value_id_1(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Value {
    let Some(Response { outcome, .. }) = request(connection, 1, method, params).response else {
        panic!("no reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{method}: {error:?}"),
    }
}

/// Connect as the local test user and require a successful handshake with the given minor version.
pub(crate) fn user_connection(state: &Arc<DaemonState>, minor: u32) -> Connection {
    // In these fixtures every caller stands in for the user's own process.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    immediate_value(
        &mut connection,
        1,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": minor}}),
    );
    connection
}

/// Call with the given id and allow 20 seconds for a deferred reply, retaining RPC error messages.
pub(crate) async fn reply_result_20(
    connection: &mut Connection,
    id: i64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    match response_20(connection, id, method, params).await.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}
