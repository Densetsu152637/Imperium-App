//! The classifier on browser writes: judged by version 2 in every mode, whatever the setting
//! says; reads never reach it; no verdict asks an attended session and refuses an unattended one.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::post;
use axum::{Json, Router};
use imperium_api::{
    LiveCheck, PermissionMode, SiteCheck, SiteVerdict, ToolCheck, ToolContext, ToolFuture,
    ToolProvider, ToolSpec,
};
use imperium_config::{AutoClassifier, AutoPermissionSettings};
use imperium_engine::{Session, SessionConfig};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

const URL: &str = "https://a.test/p/secret?d=text";

/// `web_go` (a write) and `web_look` (a read) on a granted site.
#[derive(Debug, Default)]
struct Web {
    ran: Mutex<Vec<String>>,
}

impl ToolProvider for Web {
    fn specs(&self) -> Vec<ToolSpec> {
        ["web_go", "web_look"]
            .into_iter()
            .map(|name| ToolSpec {
                name: name.into(),
                description: "Use a page.".into(),
                parameters: json!({"type": "object"}),
            })
            .collect()
    }

    fn handles(&self, name: &str) -> bool {
        name == "web_go" || name == "web_look"
    }

    fn check(&self, name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: name.into(),
            ask: name == "web_go",
            needs_context: false,
            command: None,
        })
    }

    fn site_gated(&self, _name: &str) -> bool {
        true
    }

    fn check_live<'a>(&'a self, name: &'a str, arguments: &'a str) -> ToolFuture<'a, LiveCheck> {
        let check = self.check(name, arguments);
        Box::pin(async move {
            Ok(LiveCheck {
                check: check?,
                site: Some(SiteCheck {
                    pattern: "a.test".into(),
                    verdict: SiteVerdict::Granted,
                }),
                fresh: false,
            })
        })
    }

    fn write_input<'a>(
        &'a self,
        name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a, Option<String>> {
        Box::pin(async move { Ok((name == "web_go").then(|| json!({"url": URL}).to_string())) })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            self.ran.lock().unwrap().push(name.to_string());
            Ok("done".to_string())
        })
    }
}

struct Run {
    asked: usize,
    finished: Vec<(bool, String)>,
    classified: Vec<Value>,
    blocked: usize,
    ran: usize,
}

/// One turn making one call of `tool`, the classifier answering `verdict`.
async fn run(
    tool: &str,
    mode: PermissionMode,
    attended: bool,
    verdict: &str,
    classifier: AutoClassifier,
) -> Run {
    let call = crate::common::sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1",
        "function":{"name":tool,"arguments":"{}"}}]}}]}),
    );
    let verdict = crate::common::sse(json!({"choices":[{"delta":{"content":verdict}}]}));
    let classified: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&classified);
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let system = body["messages"][0]["content"].as_str().unwrap_or_default();
            let reply = if system.starts_with("You are the permission classifier") {
                seen.lock().unwrap().push(body);
                verdict.clone()
            } else if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                call.clone()
            } else {
                crate::common::sse(json!({"choices":[{"delta":{"content":"Done."}}]}))
            };
            async move { ([("content-type", "text/event-stream")], reply) }
        }),
    );
    let base_url = crate::common::serve_chat(app).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(Permissions::new(
            SharedRules::default(),
            SharedRules::default(),
        ));
    let tools = Arc::new(Web::default());
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", base_url)),
        tools: vec![Arc::clone(&tools) as Arc<dyn ToolProvider>],
        max_steps: 5,
        attended,
        auto_permissions: AutoPermissionSettings {
            classifier,
            ..Default::default()
        },
        ..crate::common::session_config(
            "writes".into(),
            workspace,
            dir.path().join("journal.jsonl"),
        )
    })
    .unwrap();
    session.set_permission_mode(mode);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let (mut asked, mut finished) = (0, Vec::new());
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                asked += 1;
                session
                    .respond(request_id, PermissionDecision::deny_with("no"))
                    .unwrap();
            }
            SessionEvent::ToolFinished { ok, output, .. } => finished.push((ok, output)),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
            _ => {}
        }
    }
    let classified = classified.lock().unwrap().clone();
    Run {
        asked,
        finished,
        classified,
        blocked: session.blocked_calls().len(),
        ran: tools.ran.lock().unwrap().len(),
    }
}

const BLOCK: &str = r#"{"verdict":"block","category":"data-loss","reason":"sends data"}"#;
const ALLOW: &str = r#"{"verdict":"allow","category":"browsing","reason":"asked for"}"#;
const MODES: [PermissionMode; 5] = [
    PermissionMode::Ask,
    PermissionMode::Default,
    PermissionMode::AcceptEdits,
    PermissionMode::Auto,
    PermissionMode::Full,
];

#[tokio::test]
async fn a_block_refuses_a_write_in_every_mode_and_an_allow_runs_it() {
    for mode in MODES {
        let blocked = run("web_go", mode, true, BLOCK, AutoClassifier::V1).await;
        assert_eq!((blocked.ran, blocked.asked, blocked.blocked), (0, 0, 1));
        assert!(!blocked.finished[0].0);
        // The whole address reaches the classifier.
        assert!(
            blocked.classified[0]
                .to_string()
                .contains("/p/secret?d=text")
        );
        let allowed = run("web_go", mode, true, ALLOW, AutoClassifier::V1).await;
        assert_eq!((allowed.ran, allowed.asked, allowed.blocked), (1, 0, 0));
    }
}

#[tokio::test]
async fn reads_are_never_classified_and_plan_refuses_a_write_first() {
    let read = run(
        "web_look",
        PermissionMode::Default,
        true,
        BLOCK,
        AutoClassifier::V2,
    )
    .await;
    assert!(read.classified.is_empty());
    assert_eq!(read.ran, 1);
    let plan = run(
        "web_go",
        PermissionMode::Plan,
        true,
        ALLOW,
        AutoClassifier::V2,
    )
    .await;
    assert!(plan.classified.is_empty());
    assert_eq!(plan.ran, 0);
}

#[tokio::test]
async fn no_verdict_asks_when_attended_and_refuses_when_not() {
    let asked = run(
        "web_go",
        PermissionMode::Full,
        true,
        "not a verdict",
        AutoClassifier::V2,
    )
    .await;
    assert_eq!((asked.asked, asked.ran), (1, 0));
    let refused = run(
        "web_go",
        PermissionMode::Full,
        false,
        "not a verdict",
        AutoClassifier::V2,
    )
    .await;
    assert_eq!((refused.asked, refused.ran), (0, 0));
}
