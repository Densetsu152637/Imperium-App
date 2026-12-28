//! The network-layer site guard against a stand-in browser. The same checks against a real
//! browser (request counters, workers, popups) need one and are not here.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::conn::Conn;
use super::fetch_guard::{Judge, State};
use crate::cdp::{Pipe, Remote};

/// Lets only `ok.test` load.
fn only_ok() -> Judge {
    Arc::new(|_, url| (!url.starts_with("https://ok.test/")).then(|| "not allowed".to_string()))
}

fn event(value: Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

fn paused(session: &str, request: &str, url: &str) -> Vec<u8> {
    event(
        json!({"method": "Fetch.requestPaused", "sessionId": session,
                 "params": {"requestId": request, "request": {"url": url}}}),
    )
}

fn attached(session: &str, target: &str, kind: &str, opener: Option<&str>) -> Vec<u8> {
    event(json!({"method": "Target.attachedToTarget", "params": {
        "sessionId": session, "waitingForDebugger": true,
        "targetInfo": {"targetId": target, "type": kind, "openerId": opener}}}))
}

/// The next command the daemon sent, answered with success.
async fn next(remote: &mut Remote) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), remote.commands.recv())
        .await
        .expect("a command")
        .expect("an open pipe");
    let command: Value = serde_json::from_slice(&frame).unwrap();
    let answer = event(json!({"id": command["id"], "result": {}}));
    remote.replies.send(answer).await.unwrap();
    command
}

#[tokio::test]
async fn a_redirect_or_popup_to_an_ungranted_site_is_failed_and_reported() {
    let (pipe, mut remote) = Pipe::pair();
    let conn = Conn::new(pipe, PathBuf::from("log"));
    let owner = {
        let mut guards = conn.guards().lock().unwrap();
        let owner = guards.add(only_ok(), None);
        guards.tab(owner, "T0", 1);
        owner
    };
    assert!(conn.start_guarding());
    // A popup of the tab is guarded before it runs.
    let popup = attached("P", "T9", "page", Some("T0"));
    remote.replies.send(popup).await.unwrap();
    let methods = [
        next(&mut remote).await["method"].clone(),
        next(&mut remote).await["method"].clone(),
        next(&mut remote).await["method"].clone(),
    ];
    assert_eq!(
        methods,
        [
            "Fetch.enable",
            "Target.setAutoAttach",
            "Runtime.runIfWaitingForDebugger"
        ]
    );
    for (request, url, answer) in [
        ("1", "https://ok.test/a", "Fetch.continueRequest"),
        ("2", "https://other.test/?q=1", "Fetch.failRequest"),
    ] {
        remote
            .replies
            .send(paused("P", request, url))
            .await
            .unwrap();
        let command = next(&mut remote).await;
        assert_eq!(command["method"], answer);
        assert_eq!(command["params"]["requestId"], request);
    }
    let refused = conn.guards().lock().unwrap().take_refused(owner);
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].0, "https://other.test/?q=1");
}

#[tokio::test]
async fn a_pause_with_no_handler_is_failed() {
    let (pipe, mut remote) = Pipe::pair();
    let _conn = Conn::new(pipe, PathBuf::from("log"));
    remote
        .replies
        .send(paused("S", "7", "https://ok.test/"))
        .await
        .unwrap();
    let command = next(&mut remote).await;
    assert_eq!(command["method"], "Fetch.failRequest");
    assert_eq!(command["params"]["requestId"], "7");
}

#[test]
fn a_session_nobody_owns_needs_every_guard_and_with_none_loads_nothing() {
    let mut guards = State::default();
    assert!(guards.refuses("gone", "https://ok.test/"));
    let first = guards.add(only_ok(), None);
    assert!(!guards.refuses("worker", "https://ok.test/"));
    guards.add(Arc::new(|_, _| Some("no".to_string())), None);
    assert!(guards.refuses("worker", "https://ok.test/"));
    guards.remove(first);
    assert!(guards.refuses("worker", "https://ok.test/"));
}

#[test]
fn a_tab_attached_before_the_guard_is_still_known_as_that_tab() {
    let mut state = State::default();
    let owner = state.add(
        Arc::new(|tab, _: &str| (tab != Some(1)).then(|| "not allowed".to_string())),
        None,
    );
    state.tab(owner, "T0", 1);
    state.attached("S0", "T0");
    assert!(!state.refuses("S0", "https://ok.test/"));
}
