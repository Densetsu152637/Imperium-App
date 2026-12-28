//! With the bundled pack active, every agent of a session, subagents included, is told to read its
//! text by reference and how to run its Node tools for agents, or that they are unavailable. How
//! the note is worded with and without Node is tested beside it, with an injected `PATH`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_core::DaemonState;
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

type Prompts = Arc<Mutex<Vec<String>>>;

/// Root: `delegate`, after the pack's manifest if there is one, spawns a subagent and awaits it. Every system prompt is recorded.
async fn serve(prompts: Prompts) -> String {
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let prompts = Arc::clone(&prompts);
        async move {
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let system = messages[0]["content"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let subagent = system.starts_with("You are an Imperium subagent");
            prompts.lock().unwrap().push(system);
            let last = messages.last().cloned().unwrap_or_default();
            let said = last["content"].as_str().unwrap_or_default();
            let tool = |id: &str, name: &str, arguments: Value| {
                json!({"tool_calls": [{"index": 0, "id": id,
                        "function": {"name": name, "arguments": arguments.to_string()}}]})
            };
            let delta = if !subagent && said.ends_with("delegate") {
                tool("spawn", "spawn_agent", json!({"brief": "look around"}))
            } else if !subagent && said.starts_with("started ") {
                tool("await", "await_tasks", json!({}))
            } else {
                json!({"content": "ok"})
            };
            let chunk = json!({"choices": [{"delta": delta}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }
    })
    .await
}

/// The system prompts of one turn that delegates, under `workflow`.
async fn prompts_of_a_turn(workflow: &str) -> Vec<String> {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let prompts = Prompts::default();
    let url = serve(Arc::clone(&prompts)).await;
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenforce = \"off\"\n{workflow}\n[memory]\nenabled = false"
    );
    let settings = crate::common::config::settings(config);
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let (session, mut events) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    session.send("delegate".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.agent_id == "root" && matches!(event.event, SessionEvent::TurnCompleted { .. })
            {
                break;
            }
        }
    })
    .await
    .expect("the turn ends within 30 s");
    let prompts = prompts.lock().unwrap();
    prompts.clone()
}

/// The root's and the subagent's system prompts.
fn root_and_subagent(prompts: &[String]) -> [&String; 2] {
    ["You are Imperium,", "You are an Imperium subagent"].map(|start| {
        prompts
            .iter()
            .find(|prompt| prompt.starts_with(start))
            .unwrap_or_else(|| panic!("no prompt starts with {start:?}"))
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_root_and_its_subagents_are_told_how_to_use_the_bundled_pack() {
    // The pack beside the program, where a build of the app put one, or the source tree's.
    let scripts = std::path::Path::new("policy")
        .join("imperium-doctrine")
        .join("scripts");
    let plan = format!(
        "{}\" ready --plan PLAN_FOLDER`",
        scripts.join("plan.mjs").display()
    );
    let prompts = prompts_of_a_turn("default_pack = true").await;
    for prompt in root_and_subagent(&prompts) {
        assert!(prompt.contains("`imperium-doctrine:<path>`"), "{prompt}");
        // Whichever it is depends on whether this machine has Node.
        assert!(
            prompt.contains(&plan) || prompt.contains("Node 24 or newer is not installed"),
            "{prompt}"
        );
        // The folder alone is not named, nor a script of another host.
        assert!(
            !prompt.contains(&format!("{}\"", scripts.display())),
            "{prompt}"
        );
        assert!(!prompt.contains("workflows/swarm"), "{prompt}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_bundled_pack_nothing_is_said() {
    let prompts = prompts_of_a_turn("default_pack = false").await;
    for prompt in root_and_subagent(&prompts) {
        assert!(
            !prompt.contains("workflow pack imperium-doctrine"),
            "{prompt}"
        );
        assert!(!prompt.contains("Node 24"), "{prompt}");
    }
}
