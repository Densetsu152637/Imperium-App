//! `mods.load_trusted`: the desktop app's load-time check of a trusted mod before it runs in the
//! app's own window. Only the installed desktop app may ask (an agent's command, a mod's page, a
//! plain token holder and a paired phone are refused), a daemon running as a server refuses it
//! for everyone, and a mod the user did not trust is refused with `trust was not granted`. The
//! checks of the record, the hash and the operating system's prompt are tested beside the code
//! (`mod_install.rs`), where a presence provider can stand in for the prompt.
//!
//! The desktop app is identified by the operating system from the process on the other end of the
//! local socket, which a test cannot be: `as_desktop_app_for_tests` (the `testing` feature) stands
//! in for it.

use crate::common::rpc::response_id_5 as call;

use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response, codes, server_features};
use serde_json::{Value, json};

fn state(extra: &str, home: &std::path::Path) -> Arc<DaemonState> {
    let settings = crate::common::config::settings(extra);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

async fn shake(connection: &mut Connection, name: &str) {
    let handshake = json!({"client": {"name": name, "version": "0"},
                           "protocol": {"major": 0, "minor": 86}});
    let response = call(connection, "system.handshake", handshake).await;
    assert!(matches!(response.outcome, Outcome::Result(_)));
}

fn error(response: Response) -> (i32, String, Option<Value>) {
    match response.outcome {
        Outcome::Error(error) => (error.code, error.message, error.data),
        Outcome::Result(value) => panic!("expected an error, got {value}"),
    }
}

fn load() -> Value {
    json!({"id": "demo", "sha256": "0".repeat(64)})
}

#[tokio::test]
async fn only_the_desktop_app_may_load_a_trusted_mod() {
    let home = tempfile::tempdir().unwrap();
    let daemon = state("", home.path());

    // An agent's command, a hook, a mod's page and a plain token holder all look like this.
    let mut anyone = Connection::new(Arc::clone(&daemon));
    shake(&mut anyone, "anyone").await;
    let (code, message, _) = error(call(&mut anyone, "mods.load_trusted", load()).await);
    assert_eq!(code, codes::FORBIDDEN, "{message}");
    assert!(message.contains("permission denied"), "{message}");

    // A paired phone, even with a scope that were to name the method.
    for allowed in [
        vec!["session.list"],
        vec!["session.list", "mods.load_trusted"],
    ] {
        let mut phone = Connection::restricted(Arc::clone(&daemon), allowed);
        shake(&mut phone, "phone").await;
        let (code, message, _) = error(call(&mut phone, "mods.load_trusted", load()).await);
        assert!(
            code == codes::FORBIDDEN || code == codes::METHOD_NOT_FOUND,
            "{code} {message}"
        );
    }

    // The app itself, for a mod nobody trusted: refused, in the words the app falls back on.
    let mut app = Connection::new(Arc::clone(&daemon)).as_desktop_app_for_tests();
    shake(&mut app, "imperium-desktop").await;
    let (code, message, _) = error(call(&mut app, "mods.load_trusted", load()).await);
    assert_eq!(code, codes::INVALID_PARAMS, "{message}");
    assert!(
        message.starts_with(imperium_protocol::errors::TRUST_NOT_GRANTED),
        "{message}"
    );

    // Params by position are refused before anything is looked up.
    let (code, message, _) = error(
        call(
            &mut app,
            "mods.load_trusted",
            json!(["demo", "0".repeat(64)]),
        )
        .await,
    );
    assert_eq!(code, codes::INVALID_PARAMS, "{message}");
}

#[tokio::test]
async fn a_server_refuses_to_load_a_trusted_mod_even_for_the_desktop_app() {
    let home = tempfile::tempdir().unwrap();
    let daemon = state("[daemon]\nserver = true", home.path());
    let mut app = Connection::new(Arc::clone(&daemon)).as_desktop_app_for_tests();
    shake(&mut app, "imperium-desktop").await;
    let mut anyone = Connection::new(Arc::clone(&daemon));
    shake(&mut anyone, "anyone").await;
    for connection in [&mut app, &mut anyone] {
        let (code, _, data) = error(call(connection, "mods.load_trusted", load()).await);
        assert_eq!(code, codes::UNAVAILABLE_ON_SERVER);
        assert_eq!(
            data,
            Some(json!({"feature": server_features::TERMINAL_GRANT}))
        );
    }
}
