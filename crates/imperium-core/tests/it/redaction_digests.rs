//! An export holds no digest of unredacted text, checked through `redact_session` over a real
//! session. The case is the one no event field covers: a written harness imports a package that
//! is then rewritten, and runs contained, so its new closure hash stands only in the result text.

use std::sync::Arc;
use std::time::{Duration, Instant};

use imperium_config::{MemorySecrets, Paths};
use imperium_core::DaemonState;
use imperium_protocol::methods::RedactionOptions;
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

const TALLY: &str = r#"meta { version: "1.0.0" }

pub fn count(q: Untrusted<Str>, n: Int) -> Untrusted<Str> { q }
"#;

const VOTE: &str = r#"meta { version: "1.0.0" }

import authored:tally

pub harness vote(question: Untrusted<Str>, n: Int = 3) -> Untrusted<Str> {
  tally.count(question, n)
}
"#;

/// A model that writes `tally`, `vote` and a new `tally`, runs `vote` contained and ends its turn.
async fn model() -> String {
    crate::common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let done = body["messages"].as_array().map_or(0, |messages| {
            messages.iter().filter(|m| m["role"] == "tool").count()
        });
        let write = |name: &str, source: &str| {
            let arguments = json!({"name": name, "source": source, "description": "a test"});
            ("write_harness", arguments)
        };
        let script = [
            write("tally", TALLY),
            write("vote", VOTE),
            write("tally", &TALLY.replace("{ q }", "{ q + q }")),
            (
                "run_harness",
                json!({"name": "authored:session/vote", "arguments": {"question": "on?"}}),
            ),
        ];
        let delta = match script.get(done).filter(|_| body.get("tools").is_some()) {
            Some((name, arguments)) => json!({"tool_calls": [{"index": 0,
                    "id": format!("call-{done}"), "type": "function",
                    "function": {"name": name, "arguments": arguments.to_string()}}]}),
            None => json!({"content": "done"}),
        };
        let chunk = json!({"choices": [{"delta": delta}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closure_hash_named_only_in_a_result_is_not_exported() {
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let settings = crate::common::config::settings(format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{}\"\n\
         provider_tools = false\n[workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [ratio.authored]\nenabled = true\n",
        model().await
    ));
    let secrets = Arc::new(MemorySecrets::new());
    let state = DaemonState::with_secrets(Paths::under(home.path()), settings, None, secrets);
    let (session, mut events) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    session.send("go".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("an event within 60 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
            _ => {}
        }
    }
    let id = session.id().to_string();
    let saved = state
        .data_dir()
        .join("sessions")
        .join(format!("{id}.messages.json"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !saved.exists() {
        assert!(Instant::now() < deadline, "the conversation was not saved");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (_, before) = state.transcript_source(&id).unwrap();
    let plain = serde_json::to_string(&before).unwrap();
    let (_, after) = plain.split_once("ran contained (closure ").expect("a run");
    let hash = &after[..64];
    assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()), "{hash}");
    let in_a_field = format!(r#""closure_hash":"{hash}""#);
    assert!(
        !plain.contains(&in_a_field),
        "the case needs it in text only"
    );

    let shared = state
        .redact_session(&id, Vec::new(), &RedactionOptions::default())
        .unwrap();
    let exported = serde_json::to_string(&(&shared.events, &shared.conversation)).unwrap();
    assert!(exported.contains("ran contained (closure "), "{exported}");
    assert!(!exported.contains(hash), "{exported}");
}
