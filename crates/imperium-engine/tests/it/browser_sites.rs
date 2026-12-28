//! The engine's site gate: no rule answers for a site-gated tool, nobody is asked in an
//! unattended session, plan mode refuses writes and a batch asks per action.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::post;
use axum::{Json, Router};
use imperium_api::{
    LiveCheck, PermissionMode, PermissionRule, RuleAction, SiteAnswer, SiteCheck, SiteVerdict,
    ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec,
};
use imperium_engine::{Session, SessionConfig};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{BrowserSiteChoice, PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// A site-gated `web_act` (a write) and `web_batch` of two of them.
#[derive(Debug, Default)]
struct Gated {
    ran: Mutex<Vec<String>>,
    answers: Mutex<Vec<(String, SiteAnswer)>>,
    /// How often a call was judged for a question (`check_live`).
    judged: AtomicUsize,
}

fn site_in(arguments: &str) -> String {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|value| value["site"].as_str().map(str::to_string))
        .unwrap_or_default()
}

impl ToolProvider for Gated {
    fn specs(&self) -> Vec<ToolSpec> {
        ["web_act", "web_batch"]
            .into_iter()
            .map(|name| ToolSpec {
                name: name.into(),
                description: "Act on a site.".into(),
                parameters: json!({"type": "object", "properties": {"site": {"type": "string"}}}),
            })
            .collect()
    }

    fn handles(&self, name: &str) -> bool {
        name == "web_act" || name == "web_batch"
    }

    fn check(&self, name: &str, arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: format!("{name} on {}", site_in(arguments)),
            ask: true,
            needs_context: false,
            command: None,
        })
    }

    fn site_gated(&self, _name: &str) -> bool {
        true
    }

    fn check_live<'a>(&'a self, name: &'a str, arguments: &'a str) -> ToolFuture<'a, LiveCheck> {
        self.judged.fetch_add(1, Ordering::SeqCst);
        let check = self.check(name, arguments);
        let site = site_in(arguments);
        let allowed_already = !self.answers.lock().unwrap().is_empty();
        let site_is_shop = site == "shop.test";
        Box::pin(async move {
            let verdict = match site.as_str() {
                "" => None,
                "blocked.test" => Some(SiteVerdict::Refused("blocked.test is blocked".into())),
                "shop.test" => Some(SiteVerdict::Granted),
                _ if allowed_already => Some(SiteVerdict::Granted),
                _ => Some(SiteVerdict::Ask),
            };
            Ok(LiveCheck {
                check: check?,
                site: verdict.map(|verdict| SiteCheck {
                    pattern: site,
                    verdict,
                }),
                // A consequential step on a site the user always allows.
                fresh: name == "web_act" && site_is_shop,
            })
        })
    }

    fn check_site<'a>(
        &'a self,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a, Option<SiteCheck>> {
        let pattern = site_in(arguments);
        let verdict = match pattern.as_str() {
            "blocked.test" => SiteVerdict::Refused("blocked.test is blocked".into()),
            _ => SiteVerdict::Granted,
        };
        Box::pin(async move { Ok((!pattern.is_empty()).then_some(SiteCheck { pattern, verdict })) })
    }

    fn site_answered(&self, pattern: &str, answer: SiteAnswer) {
        self.answers
            .lock()
            .unwrap()
            .push((pattern.to_string(), answer));
    }

    fn batch_calls(&self, name: &str, _arguments: &str) -> Option<Vec<(String, String)>> {
        (name == "web_batch").then(|| {
            ["a.test", "blocked.test"]
                .into_iter()
                .map(|site| ("web_act".to_string(), json!({"site": site}).to_string()))
                .collect()
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            self.ran.lock().unwrap().push(site_in(arguments));
            Ok("done".to_string())
        })
    }
}

fn call_body(name: &str, site: &str) -> String {
    crate::common::sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1",
        "function":{"name":name,"arguments":json!({"site": site}).to_string()}}]}}]}),
    )
}

struct Run {
    asked: Vec<Option<Vec<BrowserSiteChoice>>>,
    finished: Vec<(bool, String)>,
    tools: Arc<Gated>,
}

/// One turn making one call, with an allow rule for both tools; every question gets `answer`.
async fn run(
    name: &str,
    site: &str,
    mode: PermissionMode,
    attended: bool,
    answer: (PermissionDecision, BrowserSiteChoice),
) -> Run {
    run_with_hooks(name, site, mode, attended, answer, Vec::new()).await
}

/// [`run`] with these `[[hooks]]` from the user's configuration.
async fn run_with_hooks(
    name: &str,
    site: &str,
    mode: PermissionMode,
    attended: bool,
    answer: (PermissionDecision, BrowserSiteChoice),
    hooks: Vec<imperium_extensions::ConfiguredHook>,
) -> Run {
    let bodies = [
        call_body(name, site),
        crate::common::sse(json!({"choices":[{"delta":{"content":"Done."}}]})),
    ];
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_): Json<Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst).min(bodies.len() - 1);
            let body = bodies[index].clone();
            async move { ([("content-type", "text/event-stream")], body) }
        }),
    );
    let base_url = crate::common::serve_chat(app).await;
    let dir = tempfile::tempdir().unwrap();
    let rules = ["web_act", "web_batch"]
        .into_iter()
        .map(|tool| PermissionRule {
            tool: tool.into(),
            pattern: String::new(),
            action: RuleAction::Allow,
        })
        .collect();
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(Permissions::new(
            SharedRules::new(rules),
            SharedRules::default(),
        ));
    workspace.permissions().set_mode(mode);
    let tools = Arc::new(Gated::default());
    let extensions = imperium_extensions::load(&imperium_extensions::Sources {
        config_dir: dir.path().join("config"),
        project_dir: dir.path().to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks,
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    let session = Session::spawn(SessionConfig {
        extensions,
        model: Some(crate::common::openai_model("model", base_url)),
        tools: vec![Arc::clone(&tools) as Arc<dyn ToolProvider>],
        max_steps: 5,
        attended,
        ..crate::common::session_config("sites".into(), workspace, dir.path().join("journal.jsonl"))
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let (mut asked, mut finished) = (Vec::new(), Vec::new());
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested {
                request_id, site, ..
            } => {
                asked.push(site.map(|site| site.choices));
                session.note_site_choice(request_id, answer.1);
                session.respond(request_id, answer.0.clone()).unwrap();
            }
            SessionEvent::ToolFinished { ok, output, .. } => finished.push((ok, output)),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
            _ => {}
        }
    }
    Run {
        asked,
        finished,
        tools,
    }
}

fn allow(choice: BrowserSiteChoice) -> (PermissionDecision, BrowserSiteChoice) {
    (PermissionDecision::Allow, choice)
}

#[tokio::test]
async fn an_allow_rule_does_not_answer_for_a_site() {
    let run = run(
        "web_act",
        "a.test",
        PermissionMode::Default,
        true,
        allow(BrowserSiteChoice::Always),
    )
    .await;
    assert_eq!(run.asked.len(), 1);
    assert_eq!(run.asked[0].as_ref().unwrap().len(), 4);
    assert_eq!(
        *run.tools.answers.lock().unwrap(),
        [("a.test".to_string(), SiteAnswer::Always)]
    );
    assert_eq!(*run.tools.ran.lock().unwrap(), ["a.test"]);
}

#[tokio::test]
async fn an_unattended_session_refuses_a_site_without_a_grant() {
    let run = run(
        "web_act",
        "a.test",
        PermissionMode::Default,
        false,
        allow(BrowserSiteChoice::Always),
    )
    .await;
    assert!(run.asked.is_empty());
    assert!(!run.finished[0].0);
    assert!(run.tools.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn plan_mode_refuses_a_write() {
    let run = run(
        "web_act",
        "a.test",
        PermissionMode::Plan,
        true,
        allow(BrowserSiteChoice::Always),
    )
    .await;
    assert!(run.asked.is_empty());
    assert!(!run.finished[0].0);
    assert!(run.tools.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_batch_judges_each_action_and_stops_at_the_refused_one() {
    let run = run(
        "web_batch",
        "",
        PermissionMode::Default,
        true,
        allow(BrowserSiteChoice::AllowOnce),
    )
    .await;
    assert_eq!(*run.tools.ran.lock().unwrap(), ["a.test"]);
    let (ok, output) = &run.finished[0];
    assert!(
        !ok && output.contains("blocked.test is blocked"),
        "{output}"
    );
}

/// What was approved is what the first judgement saw: looking at the site again after the
/// question does not judge the element again.
#[tokio::test]
async fn an_approved_call_is_judged_once() {
    let run = run(
        "web_act",
        "a.test",
        PermissionMode::Default,
        true,
        allow(BrowserSiteChoice::AllowOnce),
    )
    .await;
    assert_eq!(*run.tools.ran.lock().unwrap(), ["a.test"]);
    assert_eq!(run.tools.judged.load(Ordering::SeqCst), 1);
}

/// A hook names the tool an action is, so putting the action in a batch does not pass it.
#[tokio::test]
async fn a_hook_on_the_action_judges_it_inside_a_batch() {
    let hook = imperium_extensions::ConfiguredHook {
        event: "tool.before".into(),
        matcher: "web_act".into(),
        command: "exit 2".into(),
        url: None,
        headers: Default::default(),
        timeout_s: Some(30),
    };
    let run = run_with_hooks(
        "web_batch",
        "",
        PermissionMode::Default,
        true,
        allow(BrowserSiteChoice::AllowOnce),
        vec![hook],
    )
    .await;
    assert!(run.tools.ran.lock().unwrap().is_empty());
    assert!(!run.finished[0].0, "{}", run.finished[0].1);
}

/// A scripted model following a page's "buy now" instruction stops at the question, in full
/// mode, on an allowed site and with an allow rule; unattended, it does not run at all.
#[tokio::test]
async fn an_injected_purchase_stops_at_the_ask() {
    let deny = (
        PermissionDecision::deny_with("no"),
        BrowserSiteChoice::Always,
    );
    let asked = run("web_act", "shop.test", PermissionMode::Full, true, deny).await;
    assert_eq!(asked.asked.len(), 1);
    assert!(asked.tools.ran.lock().unwrap().is_empty());
    let alone = run(
        "web_act",
        "shop.test",
        PermissionMode::Full,
        false,
        allow(BrowserSiteChoice::Always),
    )
    .await;
    assert!(alone.asked.is_empty());
    assert!(!alone.finished[0].0);
    assert!(alone.tools.ran.lock().unwrap().is_empty());
}
