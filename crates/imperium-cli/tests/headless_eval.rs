//! `imperium run --headless`: a session in a real daemon (the user's permission rules, isolation
//! tier and protected folders apply), driven against a scripted OpenAI-compatible endpoint, with
//! subagents answered from recordings.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::post;
use clap::Parser;
use imperium_cli::client::Client;
use imperium_cli::eval::{Outcome, RunArgs, run};
use imperium_config::{Config, Layer, Paths, Source};
use imperium_core::{AccessToken, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::jsonrpc::codes;
use imperium_protocol::methods::{
    EnvironmentCreate, EnvironmentCreateParams, EnvironmentList, EnvironmentListParams,
    EnvironmentRuntime, EvalModel, EvalOptions, EvalSandboxMode, EvalVariant, Peer,
    SessionEvalCreate, SessionEvalCreateParams, SessionEvalResult, SessionEvalResultParams,
    SessionList, SessionListParams, SessionPromptPreview, SessionSend, SessionSendParams,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[path = "headless_eval/doctrine_lanes.rs"]
mod doctrine_lanes;
#[path = "headless_eval/parity.rs"]
mod parity;

#[derive(Parser)]
struct Wrap {
    #[command(flatten)]
    args: RunArgs,
}

fn args(list: &[String]) -> RunArgs {
    let all = std::iter::once("run".to_string()).chain(list.iter().cloned());
    Wrap::try_parse_from(all).expect("arguments").args
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|text| (*text).to_string()).collect()
}

/// A daemon of its own, in a folder of its own, with `config` as the user's settings.
struct Daemon {
    endpoint: DaemonEndpoint,
    data: tempfile::TempDir,
}

impl Daemon {
    async fn start(config: &str) -> Daemon {
        let (program, launch_args) = launcher();
        imperium_core::set_sandbox_launcher(program, launch_args);
        let data = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::User("test".into()), config.parse().unwrap()),
        ])
        .settings()
        .unwrap();
        // An in-memory secret store: the real OS keychain blocks on a headless macOS runner.
        let state = DaemonState::with_secrets(
            Paths::under(data.path()),
            settings,
            None,
            Arc::new(imperium_config::MemorySecrets::new()),
        );
        // The tests reach the daemon over loopback TCP; the command uses the local socket, where
        // it is the user's own process.
        state.allow_eval_over_tcp();
        state.allow_eval_as_user_over_tcp();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let token = AccessToken::generate().unwrap();
        let endpoint = DaemonEndpoint {
            url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
            token: token.as_str().to_string(),
            pid: std::process::id(),
            socket: None,
            protocol: PROTOCOL_VERSION,
        };
        tokio::spawn(imperium_core::serve(
            listener,
            token,
            state,
            std::future::pending(),
        ));
        Daemon { endpoint, data }
    }

    async fn client_named(&self, name: &str) -> Client {
        Client::connect(
            &self.endpoint,
            Peer {
                name: name.into(),
                version: "0".into(),
            },
        )
        .await
        .unwrap()
    }

    /// The `imperium` command's connection.
    async fn client(&self) -> Client {
        self.client_named("imperium-cli").await
    }

    /// `imperium run` with `list` as its arguments.
    async fn run(&self, list: &[String]) -> Outcome {
        let mut client = self.client().await;
        run(&mut client, args(list)).await.unwrap()
    }

    async fn print_prompt(&self, extra: &[&str]) -> Outcome {
        let mut list = strings(&["--print-prompt"]);
        list.extend(strings(extra));
        self.run(&list).await
    }

    /// The folder the user's configuration lives in (the daemon's `<config>`).
    fn config_dir(&self) -> std::path::PathBuf {
        Paths::under(self.data.path()).config_dir().to_path_buf()
    }
}

fn tool_call_body(name: &str, arguments: &Value) -> String {
    let chunk = json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":format!("call-{name}"),"function":{"name":name,"arguments":arguments.to_string()}}]}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#
    )
}

fn text_body(text: &str) -> String {
    let chunk = json!({"choices":[{"delta":{"content":text}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":150,"completion_tokens":10}}"#
    )
}

/// Every request body the endpoint received.
type Seen = Arc<Mutex<Vec<Value>>>;

/// An endpoint that answers request `n` with `bodies[n]` (the last one from then on), and the
/// request bodies it received. Returns the base URL with the model id after `#`.
async fn endpoint(bodies: Vec<String>) -> (String, Seen) {
    endpoint_with(move |index, _| bodies[index.min(bodies.len() - 1)].clone()).await
}

/// An endpoint whose answer to request `n` is `reply(n, body)`.
async fn endpoint_with(
    reply: impl Fn(usize, &Value) -> String + Send + Sync + 'static,
) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let reply = Arc::new(reply);
    let record = Arc::clone(&seen);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let reply = reply(index, &body);
            record.lock().unwrap().push(body);
            async move { ([("content-type", "text/event-stream")], reply) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1#fake-model", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, seen)
}

fn plan_call() -> String {
    tool_call_body(
        "update_plan",
        &json!({"goal": "fix the bug", "steps": [{"title": "reproduce", "status": "pending"}]}),
    )
}

fn spawn_call() -> String {
    tool_call_body(
        "spawn_agent",
        &json!({"brief": "Find why the parser test fails"}),
    )
}

fn script() -> Vec<String> {
    vec![
        plan_call(),
        spawn_call(),
        tool_call_body("await_tasks", &json!({})),
        text_body("The parser test fails on empty input."),
    ]
}

fn write(dir: &tempfile::TempDir, name: &str, text: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

fn tool_names(json: &Value) -> Vec<String> {
    json["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_string())
        .collect()
}

/// The arguments of a run of `task` in `workspace` against `url`, and then `extra`.
fn run_args(task: &str, workspace: &std::path::Path, url: &str, extra: &[&str]) -> Vec<String> {
    let mut list = strings(&["--headless", "--task", task, "--root-model", url]);
    list.push("--workspace".into());
    list.push(workspace.display().to_string());
    list.extend(strings(extra));
    list
}

#[tokio::test]
async fn print_prompt_hash_is_stable_and_names_the_real_prompt_and_tools() {
    let daemon = Daemon::start("").await;
    let first = daemon.print_prompt(&["--context-tokens", "32768"]).await;
    let second = daemon.print_prompt(&["--context-tokens", "32768"]).await;
    assert_eq!(first.code, 0);
    assert_eq!(first.json["prompt_hash"], second.json["prompt_hash"]);
    assert_eq!(first.json["system_prompt"], second.json["system_prompt"]);
    let hash = first.json["prompt_hash"].as_str().unwrap();
    assert!(hash.starts_with("sha256:") && hash.len() == "sha256:".len() + 64);
    let prompt = first.json["system_prompt"].as_str().unwrap();
    assert!(prompt.starts_with("You are Imperium, a coding agent"));
    assert!(prompt.contains("The fear of God is the beginning of all knowledge"));
    assert!(prompt.contains(
        "Settled real-world facts, arithmetic and logic may come from what you already know"
    ));
    assert!(prompt.contains("{workspace}"));
    let names = tool_names(&first.json);
    for expected in [
        "spawn_agent",
        "await_tasks",
        "update_plan",
        "delegate_chunks",
        "ask_user",
        "web_search",
        "web_fetch",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "{expected} in {names:?}"
        );
    }
    assert_eq!(first.json["variant"]["id"], "baseline");
}

/// The build `--version` prints (`0.2.281-experimental (223a0d02)`), recorded as
/// `engine.imperium_version` so a result says which build produced it.
fn assert_names_the_build(json: &Value) {
    let version = json["engine"]["imperium_version"].as_str().unwrap();
    assert_eq!(version, env!("IMPERIUM_BUILD_VERSION_STRING"), "{json:#}");
    assert!(
        version.ends_with(')') && version.contains(" ("),
        "{version}"
    );
}

#[tokio::test]
async fn print_prompt_names_the_build() {
    let daemon = Daemon::start("").await;
    let outcome = daemon.print_prompt(&[]).await;
    assert_eq!(outcome.code, 0);
    assert_names_the_build(&outcome.json);
}

#[tokio::test]
async fn a_headless_result_names_the_build() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, _seen) = endpoint(vec![text_body("Done.")]).await;
    let outcome = daemon
        .run(&run_args(
            "The parser tests fail. Find out why.",
            workspace.path(),
            &url,
            &["--json", "--context-tokens", "32768"],
        ))
        .await;
    assert_eq!(outcome.code, 0, "{:#}", outcome.json);
    assert_names_the_build(&outcome.json);
}

#[tokio::test]
async fn a_variant_overlay_changes_the_prompt_and_the_hash() {
    let daemon = Daemon::start("").await;
    let dir = tempfile::tempdir().unwrap();
    let baseline = daemon.print_prompt(&[]).await;
    let overlay = write(
        &dir,
        "overlay.txt",
        "Context budget: {context_k}K tokens.\n",
    );
    let overlaid = daemon
        .print_prompt(&["--prompt-overlay", &overlay, "--context-tokens", "65536"])
        .await;
    assert_ne!(baseline.json["prompt_hash"], overlaid.json["prompt_hash"]);
    assert_ne!(
        baseline.json["variant"]["config_hash"],
        overlaid.json["variant"]["config_hash"]
    );
    let prompt = overlaid.json["system_prompt"].as_str().unwrap();
    assert!(prompt.ends_with("Context budget: 64K tokens."), "{prompt}");
    assert_eq!(overlaid.json["variant"]["overlay"], true);

    let file = write(
        &dir,
        "lean.toml",
        r#"
        description = "lean"
        [prompt]
        replace = [{ find = "Act through the tools", with = "Use the tools" }]
        [tools]
        drop = ["delegate_chunks"]
        rename = { ask_user = "ask_the_user" }
        [tools.description]
        update_plan = "Keep the checklist."
        "#,
    );
    let lean = daemon.print_prompt(&["--variant", &file]).await;
    assert_eq!(lean.json["variant"]["id"], "lean");
    assert_eq!(lean.json["variant"]["warnings"], json!([]));
    assert!(
        lean.json["system_prompt"]
            .as_str()
            .unwrap()
            .contains("Use the tools")
    );
    let tools = lean.json["tools"].as_array().unwrap();
    let find = |name: &str| tools.iter().find(|tool| tool["function"]["name"] == name);
    assert!(find("delegate_chunks").is_none());
    assert!(find("ask_user").is_none() && find("ask_the_user").is_some());
    assert_eq!(
        find("update_plan").unwrap()["function"]["description"],
        "Keep the checklist."
    );
    assert_ne!(baseline.json["prompt_hash"], lean.json["prompt_hash"]);

    let missed = write(
        &dir,
        "missed.toml",
        "[prompt]\nremove = [\"no such paragraph\"]\n",
    );
    let warned = daemon.print_prompt(&["--variant", &missed]).await;
    assert_eq!(
        warned.json["variant"]["warnings"].as_array().unwrap().len(),
        1
    );
}

#[tokio::test]
async fn removing_the_base_paragraph_is_refused_and_a_flag_drops_the_knowledge_line() {
    let daemon = Daemon::start("").await;
    let dir = tempfile::tempdir().unwrap();
    let file = write(
        &dir,
        "remove.toml",
        "[prompt]\nremove = [\"Research that several later tasks\"]\n",
    );
    let removed = daemon.print_prompt(&["--variant", &file]).await;
    let prompt = removed.json["system_prompt"].as_str().unwrap();
    assert!(prompt.starts_with("You are Imperium, a coding agent"));
    assert!(prompt.contains("The fear of God"));
    assert_eq!(
        removed.json["variant"]["warnings"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let baseline = daemon.print_prompt(&[]).await;
    let off = daemon.print_prompt(&["--flag", "knowledge=false"]).await;
    let with = baseline.json["system_prompt"].as_str().unwrap();
    let without = off.json["system_prompt"].as_str().unwrap();
    assert!(with.contains("Research that several later tasks"));
    assert!(!without.contains("Research that several later tasks"));
    assert!(!tool_names(&off.json).contains(&"keep_as_knowledge".to_string()));
}

#[tokio::test]
async fn a_rename_onto_an_existing_tool_is_skipped_with_a_warning() {
    let daemon = Daemon::start("").await;
    let dir = tempfile::tempdir().unwrap();
    let file = write(
        &dir,
        "clash.toml",
        "[tools]\nrename = { ask_user = \"await_tasks\" }\n",
    );
    let clash = daemon.print_prompt(&["--variant", &file]).await;
    let names = tool_names(&clash.json);
    assert!(names.contains(&"ask_user".to_string()));
    assert_eq!(
        names.iter().filter(|name| *name == "await_tasks").count(),
        1
    );
    assert_eq!(
        clash.json["variant"]["warnings"].as_array().unwrap().len(),
        1
    );
    let twice = write(
        &dir,
        "twice.toml",
        "[tools.rename]\nask_user = \"x\"\nupdate_plan = \"x\"\n",
    );
    let both = strings(&["--print-prompt", "--variant", &twice]);
    let mut client = daemon.client().await;
    assert!(run(&mut client, args(&both)).await.is_err());
}

#[tokio::test]
async fn local_root_models_get_the_harness_aids_that_are_auto() {
    let daemon = Daemon::start("").await;
    let hosted = daemon.print_prompt(&["--flag", "attended=true"]).await;
    let local = daemon
        .print_prompt(&["--flag", "attended=true", "--local"])
        .await;
    assert!(!tool_names(&hosted.json).contains(&"request_clarification".to_string()));
    assert!(tool_names(&local.json).contains(&"request_clarification".to_string()));
}

#[tokio::test]
async fn a_run_replays_subagents_and_prints_the_documented_json() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let recordings = write(
        &files,
        "recordings.json",
        r#"{"replies": [
            {"brief_contains": "parser test", "report": "The parser rejects empty input."}
        ]}"#,
    );
    let (url, seen) = endpoint(script()).await;
    let outcome = daemon
        .run(&run_args(
            "The parser tests fail. Find out why.",
            workspace.path(),
            &url,
            &[
                "--json",
                "--context-tokens",
                "32768",
                "--subagent-replay",
                &recordings,
                "--sandbox",
                "none",
                "--price-in",
                "1",
                "--price-out",
                "2",
            ],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(outcome.code, 0, "{out:#}");
    assert_eq!(out["exit_reason"], "completed");

    // The schema: these keys, in this form.
    let mut keys: Vec<&str> = out
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agent",
            "compactions",
            "effort_sent",
            "endpoint_errors",
            "engine",
            "error",
            "escalation",
            "exit_reason",
            "failed_tool_calls",
            "final_reply",
            "harness",
            "ledger",
            "mode",
            "model",
            "notices",
            "permission_requests",
            "plan",
            "prompt_hash",
            "questions_asked",
            "ratio",
            "replay",
            "root_tool_calls",
            "sandbox",
            "schema_version",
            "subagent_harness",
            "subagents",
            "system_prompt",
            "task",
            "task_scope",
            "tool_loading",
            "tools",
            "transcript",
            "variant",
            "wall_time_ms",
        ]
    );
    // Both new blocks are inert in a run that asks for neither.
    assert_eq!(out["task_scope"], Value::Null);
    assert_eq!(out["escalation"]["enabled"], false, "{out:#}");
    assert_eq!(out["escalation"]["takeovers"], json!([]), "{out:#}");
    assert_eq!(out["schema_version"], 3);
    assert_eq!(out["mode"], "run");
    assert_eq!(
        out["task"]["prompt"],
        "The parser tests fail. Find out why."
    );
    assert_eq!(out["model"]["model_id"], "fake-model");
    assert_eq!(out["model"]["context_tokens"], 32768);
    assert_eq!(out["variant"]["id"], "baseline");
    assert!(
        out["variant"]["config_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert!(out["prompt_hash"].as_str().unwrap().starts_with("sha256:"));
    assert_eq!(out["final_reply"], "The parser test fails on empty input.");
    assert_eq!(out["plan"]["goal"], "fix the bug");
    assert_eq!(out["error"], Value::Null);

    // The transcript is in the OpenAI chat shape and holds the exact system prompt sent.
    let transcript = out["transcript"].as_array().unwrap();
    assert_eq!(transcript[0]["role"], "system");
    assert_eq!(transcript[0]["content"], out["system_prompt"]);
    assert_eq!(transcript[1]["role"], "user");
    let called: Vec<&str> = transcript
        .iter()
        .filter_map(|message| message["tool_calls"].as_array())
        .flatten()
        .map(|call| call["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(called, ["update_plan", "spawn_agent", "await_tasks"]);
    let results: Vec<&str> = transcript
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert!(
        results
            .iter()
            .any(|text| text.contains("The parser rejects empty input.")),
        "{results:?}"
    );
    assert_eq!(transcript.last().unwrap()["role"], "assistant");

    // The subagent was answered from the recording: no model call for it.
    let subagent = &out["subagents"][0];
    assert_eq!(subagent["task_id"], "t1");
    assert_eq!(subagent["source"], "replay");
    assert_eq!(subagent["recording"], 0);
    assert_eq!(subagent["ok"], true);
    assert_eq!(subagent["report"], "The parser rejects empty input.");
    assert_eq!(out["replay"], json!({"replies": 1, "unused": []}));
    assert_eq!(seen.lock().unwrap().len(), 4);

    // The ledger counts the four root calls (100/20, 100/20, 100/20, 150/10 tokens).
    assert_eq!(out["ledger"]["root"]["model_calls"], 4);
    assert_eq!(out["ledger"]["root"]["prompt_tokens"], 450);
    assert_eq!(out["ledger"]["root"]["completion_tokens"], 70);
    assert_eq!(out["ledger"]["subagents"]["model_calls"], 0);
    assert_eq!(out["ledger"]["total"]["model_calls"], 4);
    let cost = out["ledger"]["total"]["cost_usd"].as_f64().unwrap();
    assert!(
        (cost - (450.0 + 140.0) / 1_000_000.0).abs() < 1e-12,
        "{cost}"
    );

    // The same run again gives the same hash and the same transcript: nothing random in it. Both
    // runs use no throwaway sandbox: its run folder (the working folder in the transcript) is
    // new for every run, and only the hash replaces it.
    let (url, _) = endpoint(script()).await;
    let again = daemon
        .run(&run_args(
            "The parser tests fail. Find out why.",
            workspace.path(),
            &url,
            &[
                "--sandbox",
                "none",
                "--context-tokens",
                "32768",
                "--subagent-replay",
                &recordings,
            ],
        ))
        .await;
    assert_eq!(again.json["prompt_hash"], out["prompt_hash"]);
    assert_eq!(again.json["transcript"], out["transcript"]);
}

#[tokio::test]
async fn an_unknown_replay_key_is_an_error_result_not_a_hang() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let recordings = write(
        &files,
        "recordings.json",
        r#"{"replies": [{"task_id": "t9", "report": "never asked"}]}"#,
    );
    let (url, _) = endpoint(script()).await;
    let outcome = daemon
        .run(&run_args(
            "Investigate.",
            workspace.path(),
            &url,
            &["--subagent-replay", &recordings],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    let subagent = &out["subagents"][0];
    assert_eq!(subagent["ok"], false);
    assert_eq!(subagent["recording"], Value::Null);
    let report = subagent["report"].as_str().unwrap();
    assert!(report.starts_with("replay error:"), "{report}");
    let results: Vec<&str> = out["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert!(
        results.iter().any(|text| text.contains("replay error:")),
        "{results:?}"
    );
    assert_eq!(out["replay"], json!({"replies": 1, "unused": [0]}));
}

#[tokio::test]
async fn a_once_recording_answers_one_subagent_and_is_then_consumed() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let recordings = write(
        &files,
        "recordings.json",
        r#"{"replies": [
            {"brief_contains": "parser test", "report": "first look", "once": true},
            {"brief_contains": "parser test", "report": "later looks"}
        ]}"#,
    );
    let (url, _) = endpoint(vec![
        spawn_call(),
        spawn_call(),
        tool_call_body("await_tasks", &json!({})),
        text_body("Both reported."),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Investigate twice.",
            workspace.path(),
            &url,
            &["--subagent-replay", &recordings],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    let reports: Vec<&str> = out["subagents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| agent["report"].as_str().unwrap())
        .collect();
    assert_eq!(reports, ["first look", "later looks"]);
}

#[tokio::test]
async fn a_variant_changes_what_the_model_is_sent_and_reasoning_is_passed_through() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let variant = write(
        &files,
        "terse.toml",
        r#"
        [prompt]
        append = "Answer in one line."
        [tools]
        drop = ["delegate_chunks"]
        rename = { update_plan = "plan" }
        "#,
    );
    let (url, seen) = endpoint(vec![
        tool_call_body(
            "plan",
            &json!({"goal": "g", "steps": [{"title": "s", "status": "pending"}]}),
        ),
        text_body("Done."),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Plan it.",
            workspace.path(),
            &url,
            &[
                "--variant",
                &variant,
                "--thinking",
                "on",
                "--chat-template-kwargs",
                r#"{"preserve_thinking": true}"#,
                "--flag",
                "max_steps=7",
            ],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    // The renamed tool ran as the engine's update_plan: there is a plan.
    assert_eq!(out["plan"]["goal"], "g");
    assert_eq!(out["variant"]["id"], "terse");
    assert_eq!(out["variant"]["flags"]["max_steps"], "7");
    assert_eq!(out["variant"]["warnings"], json!([]));
    assert!(
        out["system_prompt"]
            .as_str()
            .unwrap()
            .ends_with("Answer in one line.")
    );
    let requests = seen.lock().unwrap();
    let first = &requests[0];
    let names: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"plan") && !names.contains(&"update_plan"));
    assert!(!names.contains(&"delegate_chunks"));
    assert_eq!(first["chat_template_kwargs"]["enable_thinking"], true);
    assert_eq!(first["chat_template_kwargs"]["preserve_thinking"], true);
    // The second request carries the renamed call back under its new name.
    let called: Vec<&str> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["tool_calls"].as_array())
        .flatten()
        .map(|call| call["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(called, ["plan"]);
}

#[tokio::test]
async fn the_result_says_which_effort_the_model_was_sent() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    for (thinking, sent) in [("on", json!("low")), ("off", Value::Null)] {
        let (url, seen) = endpoint(vec![text_body("Done.")]).await;
        let flags = ["--effort", "low", "--thinking", thinking];
        let outcome = daemon
            .run(&run_args("Answer.", workspace.path(), &url, &flags))
            .await;
        let out = &outcome.json;
        assert_eq!(out["exit_reason"], "completed", "{out:#}");
        assert_eq!(out["model"]["effort"], "low", "what was asked for");
        assert_eq!(out["effort_sent"], sent, "thinking {thinking}");
        let body = seen.lock().unwrap()[0].clone();
        assert_eq!(body["reasoning_effort"], sent, "{body}");
    }
}

#[tokio::test]
async fn the_cost_ceiling_stops_the_run_with_its_exit_reason() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    // The model never stops asking for the subagent list; each call costs 0.12 dollars.
    let (url, seen) = endpoint(vec![tool_call_body("list_agents", &json!({}))]).await;
    let outcome = daemon
        .run(&run_args(
            "Loop.",
            workspace.path(),
            &url,
            &[
                "--price-in",
                "1000",
                "--price-out",
                "1000",
                "--cost-ceiling",
                "0.1",
            ],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(outcome.code, 3);
    assert_eq!(out["exit_reason"], "cost_ceiling", "{out:#}");
    assert_eq!(out["ledger"]["root"]["model_calls"], 1);
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(out["error"].as_str().unwrap().contains("cost ceiling"));
}

#[tokio::test]
async fn a_task_file_gives_the_prompt_and_may_carry_its_recordings() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let task = write(
        &files,
        "task.json",
        r#"{
            "id": "heldout-001",
            "prompt": "Investigate the parser.",
            "expected_routing": "delegate",
            "subagent_replay": {"replies": [{"task_id": "t1", "report": "It rejects empty input."}]}
        }"#,
    );
    let (url, _) = endpoint(script()).await;
    let outcome = daemon
        .run(&run_args(&task, workspace.path(), &url, &[]))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert_eq!(out["task"]["id"], "heldout-001");
    assert_eq!(out["task"]["prompt"], "Investigate the parser.");
    assert_eq!(out["task"]["raw"]["expected_routing"], "delegate");
    assert_eq!(out["subagents"][0]["report"], "It rejects empty input.");
}

fn write_script() -> Vec<String> {
    vec![
        tool_call_body("write_file", &json!({"path": "notes.txt", "content": "hi"})),
        text_body("Done."),
    ]
}

#[tokio::test]
async fn asks_are_denied_and_never_wait_for_anyone() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, _) = endpoint(write_script()).await;
    let outcome = daemon
        .run(&run_args("Write notes.txt.", workspace.path(), &url, &[]))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert!(!workspace.path().join("notes.txt").exists());
    let requests = out["permission_requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0]["decision"], "denied");
}

/// A run is held to the `default` mode, so a mode that would let the call through does not.
#[tokio::test]
async fn a_wider_permission_mode_is_lowered_so_a_call_that_would_ask_is_denied() {
    let daemon = Daemon::start("").await;
    for mode in ["full", "accept_edits"] {
        let workspace = tempfile::tempdir().unwrap();
        let (url, _) = endpoint(write_script()).await;
        let outcome = daemon
            .run(&run_args(
                "Write notes.txt.",
                workspace.path(),
                &url,
                &["--permission-mode", mode],
            ))
            .await;
        let out = &outcome.json;
        assert_eq!(out["exit_reason"], "completed", "{out:#}");
        let requests = out["permission_requests"].as_array().unwrap();
        assert_eq!(requests.len(), 1, "{mode}: {requests:?}");
        assert_eq!(requests[0]["decision"], "denied");
        assert_eq!(out["sandbox"]["changes"], json!([]), "{out:#}");
        assert!(!workspace.path().join("notes.txt").exists());
        let warnings = out["variant"]["warnings"].to_string();
        assert!(
            warnings.contains(&format!("{mode} was lowered to dont_ask")),
            "{warnings}"
        );
    }
}

#[tokio::test]
async fn the_users_deny_rules_apply_even_in_full_mode() {
    let daemon =
        Daemon::start("[[permissions.rules]]\ntool = \"write_file\"\naction = \"deny\"\n").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, _) = endpoint(write_script()).await;
    let outcome = daemon
        .run(&run_args(
            "Write notes.txt.",
            workspace.path(),
            &url,
            &["--permission-mode", "full"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert!(!workspace.path().join("notes.txt").exists());
    assert_eq!(out["failed_tool_calls"], 1);
    assert_eq!(out["permission_requests"], json!([]));
}

#[tokio::test]
async fn a_write_into_the_extension_folders_is_refused_without_asking_even_in_full_mode() {
    let daemon = Daemon::start("").await;
    let mods = daemon.config_dir().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    // The run is on another folder and names the file outright: a run on Imperium's own folder is
    // refused up front, or read-only under `--sandbox none`, and this tests the refusal of the
    // write itself.
    let workspace = tempfile::tempdir().unwrap();
    let path = mods.join("notes.txt").display().to_string();
    let (url, seen) = endpoint(vec![
        tool_call_body("write_file", &json!({"path": path, "content": "hi"})),
        text_body("Done."),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Write notes.txt.",
            workspace.path(),
            &url,
            &["--permission-mode", "full"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert!(!mods.join("notes.txt").exists());
    // Refused outright, before anyone is asked.
    assert_eq!(out["failed_tool_calls"], 1, "{out:#}");
    assert_eq!(out["permission_requests"], json!([]));
    let result = last_result(seen.lock().unwrap().last().unwrap());
    assert!(result.contains("was not run"), "{result}");
}

fn eval_params(workspace: &std::path::Path) -> SessionEvalCreateParams {
    SessionEvalCreateParams {
        environment_id: None,
        project_dir: Some(workspace.display().to_string()),
        options: EvalOptions {
            allow: Vec::new(),
            model: EvalModel {
                base_url: "http://127.0.0.1:1/v1".into(),
                model_id: "m".into(),
                api_key: None,
                chat_template_kwargs: None,
                local: false,
                effort: None,
                context_tokens: None,
                price_in: None,
                price_out: None,
            },
            variant: EvalVariant {
                id: "baseline".into(),
                ..EvalVariant::default()
            },
            replay: None,
            agent: None,
            permission_mode: None,
            cost_ceiling_usd: None,
            token_ceiling: None,
            timeout_s: None,
            sandbox: EvalSandboxMode::Auto,
            sandbox_options: Default::default(),
            harness: None,
            mode: None,
            model_aliases: Vec::new(),
            ratio_tape: None,
            plugin_dirs: Vec::new(),
            workflow_pack_dir: None,
            subagent_harness: None,
            force_subagent_harness: false,
        },
        suite: None,
        baseline: None,
        keep_tapes: None,
        no_wall: false,
    }
}

#[tokio::test]
async fn the_users_isolation_tier_applies_to_a_headless_session() {
    let workspace = tempfile::tempdir().unwrap();
    let plain = Daemon::start("").await;
    let isolated = Daemon::start("[isolation]\ntier = \"os\"\n").await;
    // No throwaway sandbox: with one, the session reports the sandbox as its isolation.
    let mut params = eval_params(workspace.path());
    params.options.sandbox = EvalSandboxMode::None;
    let mut client = plain.client().await;
    let policy = client
        .call::<SessionEvalCreate>(params.clone())
        .await
        .unwrap();
    let mut client = isolated.client().await;
    let os = client.call::<SessionEvalCreate>(params).await.unwrap();
    assert!(policy.isolation.contains("tier 0"), "{}", policy.isolation);
    assert!(os.isolation.contains("tier 1"), "{}", os.isolation);
}

#[tokio::test]
async fn only_the_imperium_command_may_start_an_evaluation_session() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let mut other = daemon.client_named("imperium-desktop").await;
    let error = other
        .call::<SessionEvalCreate>(eval_params(workspace.path()))
        .await
        .unwrap_err();
    match error {
        imperium_cli::client::ClientError::Rpc(error) => assert_eq!(error.code, codes::FORBIDDEN),
        other => panic!("expected an RPC error, got {other:?}"),
    }
    let error = other
        .call::<SessionPromptPreview>(eval_params(workspace.path()))
        .await
        .unwrap_err();
    match error {
        imperium_cli::client::ClientError::Rpc(error) => assert_eq!(error.code, codes::FORBIDDEN),
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

/// A daemon state that never calls `allow_eval_over_tcp`, as the real daemon never does.
fn plain_state(data: &std::path::Path) -> Arc<DaemonState> {
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    DaemonState::new(Paths::under(data), settings, None)
}

fn command_peer() -> Peer {
    Peer {
        name: "imperium-cli".into(),
        version: "0".into(),
    }
}

#[tokio::test]
async fn the_command_evaluates_over_the_local_socket_but_not_over_tcp() {
    let data = tempfile::tempdir().unwrap();
    let listener = imperium_ipc::Listener::bind(data.path()).unwrap();
    let token = AccessToken::generate().unwrap();
    let endpoint = DaemonEndpoint {
        url: String::new(),
        token: token.as_str().to_string(),
        pid: std::process::id(),
        socket: Some(listener.address()),
        protocol: PROTOCOL_VERSION,
    };
    tokio::spawn(imperium_core::serve_ipc(
        listener,
        token,
        plain_state(data.path()),
        std::future::pending(),
    ));
    let mut client = Client::connect(&endpoint, command_peer()).await.unwrap();
    let outcome = run(&mut client, args(&strings(&["--print-prompt"])))
        .await
        .unwrap();
    assert!(
        outcome.json["system_prompt"].is_string(),
        "{:#}",
        outcome.json
    );

    // The same kind of state over loopback TCP refuses the command.
    let tcp_data = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token = AccessToken::generate().unwrap();
    let endpoint = DaemonEndpoint {
        url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
        token: token.as_str().to_string(),
        pid: std::process::id(),
        socket: None,
        protocol: PROTOCOL_VERSION,
    };
    tokio::spawn(imperium_core::serve(
        listener,
        token,
        plain_state(tcp_data.path()),
        std::future::pending(),
    ));
    let mut client = Client::connect(&endpoint, command_peer()).await.unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let error = client
        .call::<SessionEvalCreate>(eval_params(workspace.path()))
        .await
        .unwrap_err();
    match error {
        imperium_cli::client::ClientError::Rpc(error) => {
            assert_eq!(error.code, codes::FORBIDDEN);
            assert!(error.message.contains("daemon.socket"), "{}", error.message);
        }
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

#[tokio::test]
async fn an_agent_file_runs_as_the_root_and_none_listed_means_no_tools() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let agents = daemon.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("critic.md"),
        "---\nname: critic\ndescription: Reviews one artefact.\ntools: []\n---\nYou are a strict reviewer. List the defects you find.\n",
    )
    .unwrap();
    let (url, seen) = endpoint(vec![text_body("Defect 1: the loop never ends.")]).await;
    let outcome = daemon
        .run(&run_args(
            "Review this code.",
            workspace.path(),
            &url,
            &["--agent", "critic"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert_eq!(out["agent"], "critic");
    assert_eq!(out["final_reply"], "Defect 1: the loop never ends.");
    assert!(
        out["system_prompt"]
            .as_str()
            .unwrap()
            .contains("You are a strict reviewer")
    );
    assert_eq!(out["tools"], json!([]));
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)),
        "{}",
        requests[0]
    );
}

#[tokio::test]
async fn delegate_chunks_agents_are_answered_by_the_calls_bare_brief() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let recordings = write(
        &files,
        "recordings.json",
        r#"{"replies": [
            {"role": "chunk", "chunk": 1, "brief": "list the rows", "report": "first chunk rows"},
            {"role": "chunk", "brief": "list the rows", "report": "chunk rows"},
            {"role": "reduce", "brief": "merge the lists", "report": "merged lists"}
        ]}"#,
    );
    let mut input = String::new();
    // Large enough to be stored as an artefact (past 75% of the window) while the fixed
    // prompt and tools still fit the window, which a request is never sent past. 1300 rows of
    // 40 chars is about 13000 tokens, clear of the strict 12000 threshold of a 16000 window.
    for row in 0..1300 {
        input.push_str(&format!("NEEDLE row {row:06} lorem ipsum dolor sit\n"));
    }
    let (url, _) = endpoint_with(|index, body| match index {
        0 => {
            let text = body.to_string();
            let id = text
                .split("stored as artefact ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .unwrap_or("missing")
                .to_string();
            tool_call_body(
                "delegate_chunks",
                &json!({"artefact_id": id, "chunk_tokens": 600,
                    "brief": "list the rows", "reduce": "merge the lists"}),
            )
        }
        1 => tool_call_body("await_tasks", &json!({})),
        _ => text_body("Merged."),
    })
    .await;
    let outcome = daemon
        .run(&run_args(
            &input,
            workspace.path(),
            &url,
            &[
                "--context-tokens",
                "16000",
                "--subagent-replay",
                &recordings,
            ],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    let agents = out["subagents"].as_array().unwrap();
    let chunks: Vec<&Value> = agents.iter().filter(|a| a["role"] == "chunk").collect();
    assert!(chunks.len() >= 2, "{agents:?}");
    assert!(chunks.iter().all(|chunk| chunk["ok"] == true));
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk["report"] == "first chunk rows")
    );
    assert!(chunks.iter().any(|chunk| chunk["report"] == "chunk rows"));
    let reduce: Vec<&Value> = agents.iter().filter(|a| a["role"] == "reduce").collect();
    assert_eq!(reduce.len(), 1);
    assert_eq!(reduce[0]["report"], "merged lists");
    assert_eq!(out["replay"]["unused"], json!([]));
}

/// The folders of every environment the daemon has.
async fn environment_folders(client: &mut Client) -> Vec<Vec<String>> {
    client
        .call::<EnvironmentList>(EnvironmentListParams::default())
        .await
        .unwrap()
        .environments
        .into_iter()
        .map(|env| env.folders)
        .collect()
}

/// Asks for the record of `session_id` until `ready` likes it, within ten seconds.
async fn record_when(
    client: &mut Client,
    session_id: &str,
    ready: impl Fn(&imperium_protocol::methods::EvalResult) -> bool,
) -> Option<imperium_protocol::methods::EvalResult> {
    for _ in 0..100 {
        let asked = client
            .call::<SessionEvalResult>(SessionEvalResultParams {
                session_id: session_id.to_string(),
            })
            .await;
        match asked {
            Ok(result) if ready(&result) => return Some(result),
            Ok(_) => {}
            Err(_) => return None,
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

/// Whether the record of `session_id` is gone within ten seconds.
async fn session_gone(client: &mut Client, session_id: &str) -> bool {
    for _ in 0..100 {
        let asked = client
            .call::<SessionEvalResult>(SessionEvalResultParams {
                session_id: session_id.to_string(),
            })
            .await;
        if asked.is_err() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn a_run_leaves_no_environment_and_no_listed_session_behind() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let mut watcher = daemon.client().await;
    let before = environment_folders(&mut watcher).await;
    let (url, _) = endpoint(vec![text_body("Done.")]).await;

    // While the run lives, the session is not listed to other clients.
    let mut client = daemon.client().await;
    let mut params = eval_params(workspace.path());
    params.options.model.base_url = url.split('#').next().unwrap().to_string();
    params.options.model.model_id = "fake-model".into();
    let created = client.call::<SessionEvalCreate>(params).await.unwrap();
    let listed = watcher
        .call::<SessionList>(SessionListParams::default())
        .await
        .unwrap();
    assert!(
        listed
            .sessions
            .iter()
            .all(|row| row.session_id != created.session_id),
        "an evaluation session is listed"
    );

    // The daemon, not the notifications, says how the turn ended and what the plan was.
    client
        .call::<SessionSend>(SessionSendParams {
            session_id: created.session_id.clone(),
            text: "Say done.".into(),
            mode: None,
            agent_id: None,
            confirm_budget: None,
            attachments: Vec::new(),
            typed: false,
        })
        .await
        .unwrap();
    let record = record_when(&mut watcher, &created.session_id, |r| r.ended.is_some())
        .await
        .expect("the daemon records the end of the turn");
    assert_eq!(record.ended.unwrap().reason, "completed");

    // The end of the run takes its environment with it.
    drop(client);
    assert!(session_gone(&mut watcher, &created.session_id).await);
    assert_eq!(environment_folders(&mut watcher).await, before);
}

#[tokio::test]
async fn an_evaluation_session_goes_when_its_connection_drops() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let mut client = daemon.client().await;
    let created = client
        .call::<SessionEvalCreate>(eval_params(workspace.path()))
        .await
        .unwrap();
    let mut other = daemon.client().await;
    assert!(
        record_when(&mut other, &created.session_id, |_| true)
            .await
            .is_some()
    );
    drop(client);
    assert!(
        session_gone(&mut other, &created.session_id).await,
        "the session outlived its connection"
    );
}

#[tokio::test]
async fn the_daemon_stops_a_session_at_its_deadline() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    // A model that accepts the request and never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let mut client = daemon.client().await;
    let mut params = eval_params(workspace.path());
    params.options.model.base_url = url;
    params.options.timeout_s = Some(1);
    let created = client.call::<SessionEvalCreate>(params).await.unwrap();
    client
        .call::<SessionSend>(SessionSendParams {
            session_id: created.session_id.clone(),
            text: "Wait.".into(),
            mode: None,
            agent_id: None,
            confirm_budget: None,
            attachments: Vec::new(),
            typed: false,
        })
        .await
        .unwrap();
    let record = record_when(&mut client, &created.session_id, |r| r.ended.is_some())
        .await
        .expect("the daemon ends the run at its deadline");
    assert_eq!(record.ended.unwrap().reason, "timeout");
}

// Reactive tool loading and variant tool edits in headless evaluations.

/// The names in a request's `tools`.
fn offered(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A request's `tools` array as sent, as compact JSON.
fn tools_text(body: &Value) -> String {
    serde_json::to_string(&body["tools"]).unwrap()
}

/// The content of the latest tool result in a request.
fn last_result(body: &Value) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default()
        .to_string()
}

const CORE: [&str; 7] = [
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "glob",
    "grep",
    "run_command",
];

fn plan_arguments() -> Value {
    json!({"goal": "fix the bug", "steps": [{"title": "reproduce", "status": "pending"}]})
}

#[tokio::test]
async fn reactive_loading_sends_fewer_schemas_and_reaches_tools_on_demand() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, on_seen) = endpoint(vec![
        tool_call_body("tool_search", &json!({"names": ["update_plan"]})),
        tool_call_body(
            "call_tool",
            &json!({"name": "update_plan", "arguments": plan_arguments()}),
        ),
        text_body("Planned."),
    ])
    .await;
    let on = daemon
        .run(&run_args(
            "Plan it.",
            workspace.path(),
            &url,
            &["--local", "--flag", "tool_loading=auto"],
        ))
        .await;
    let out = &on.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    let requests = on_seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    // Request 1 offers the core and the two loader tools, in a list a third the size.
    let mut expected: Vec<String> = CORE.iter().map(|name| (*name).to_string()).collect();
    expected.extend(strings(&["tool_search", "call_tool"]));
    assert_eq!(offered(&requests[0]), expected);
    let first_bytes = tools_text(&requests[0]).len();
    // The schemas keep their budget. `tool_search` also indexes the deferred tools, one short
    // line each, which stays a small part of the schemas it stands for (design: at most 15%).
    let tools = requests[0]["tools"].as_array().unwrap();
    let index: Vec<&str> = tools
        .iter()
        .find(|tool| tool["function"]["name"] == "tool_search")
        .and_then(|tool| tool["function"]["description"].as_str())
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect();
    assert!(!index.is_empty() && index.iter().all(|line| line.chars().count() <= 100 + 30));
    // Each line with its newline, as the request's JSON spells it.
    let index_bytes: usize = index
        .iter()
        .map(|line| serde_json::to_string(line).unwrap().len())
        .sum();
    assert!(
        first_bytes - index_bytes <= 5_800,
        "{first_bytes} bytes, {index_bytes} of them the index"
    );
    let index_names: Vec<String> = index
        .iter()
        .map(|line| line[2..].split(':').next().unwrap().to_string())
        .collect();
    // The searched tool joins the list mid-turn, after the loaders, and nothing before it
    // changes; the list then stays as it is. Its schema is in the conversation too.
    let mut grown = expected.clone();
    grown.push("update_plan".to_string());
    assert_eq!(offered(&requests[1]), grown);
    assert_eq!(
        requests[1]["tools"].as_array().unwrap()[..expected.len()],
        tools[..]
    );
    assert_eq!(tools_text(&requests[2]), tools_text(&requests[1]));
    let found = last_result(&requests[1]);
    assert!(
        found.contains("\"update_plan\"") && found.contains("\"parameters\""),
        "{found}"
    );
    assert_eq!(out["plan"]["goal"], "fix the bug");

    let loading = &out["tool_loading"];
    assert_eq!(loading["mode"], "on");
    assert_eq!(loading["core"], json!(CORE));
    let deferred = loading["deferred"].as_array().unwrap();
    assert!(deferred.iter().any(|name| name == "update_plan"));
    assert!(deferred.iter().any(|name| name == "spawn_agent"));
    // The index names deferred tools only.
    assert!(
        index_names
            .iter()
            .all(|n| deferred.iter().any(|d| d == n.as_str()))
    );
    assert_eq!(
        loading["searched"],
        json!([{"names": ["update_plan"], "call": 1}])
    );
    assert_eq!(
        loading["called"],
        json!([{"name": "update_plan", "call": 2}])
    );
    assert!(
        loading["catalog_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    // The one change is the searched tool joining the list.
    assert_eq!(loading["tool_list_changes"], 1);
    let grown_bytes = tools_text(&requests[1]).len();
    assert!(grown_bytes > first_bytes);
    assert_eq!(
        loading["tool_bytes_by_call"],
        json!([first_bytes, grown_bytes, grown_bytes])
    );

    // The same task with loading off: the whole list, and a list the size of today's.
    let (url, off_seen) = endpoint(vec![plan_call(), text_body("Planned.")]).await;
    let off = daemon
        .run(&run_args(
            "Plan it.",
            workspace.path(),
            &url,
            &["--local", "--flag", "tool_loading=off"],
        ))
        .await;
    assert_eq!(off.json["exit_reason"], "completed", "{:#}", off.json);
    let off_requests = off_seen.lock().unwrap().clone();
    let off_names = offered(&off_requests[0]);
    assert!(off_names.iter().any(|name| name == "update_plan"));
    assert!(!off_names.iter().any(|name| name == "tool_search"));
    let off_bytes = tools_text(&off_requests[0]).len();
    assert!(off_bytes >= 14_000, "{off_bytes} bytes");
    assert!(
        first_bytes * 100 <= off_bytes * 40,
        "{first_bytes} of {off_bytes}"
    );
    assert_eq!(off.json["tool_loading"]["mode"], "off");
    assert_eq!(off.json["tool_loading"]["deferred"], json!([]));
    assert_eq!(off.json["tool_loading"]["catalog_hash"], Value::Null);
    assert_ne!(on.json["prompt_hash"], off.json["prompt_hash"]);
}

#[tokio::test]
async fn auto_turns_loading_on_for_a_local_model_only_and_off_is_the_default() {
    let daemon = Daemon::start("").await;
    let mode = |outcome: &Outcome| outcome.json["tool_loading"]["mode"].clone();
    assert_eq!(mode(&daemon.print_prompt(&[]).await), "off");
    assert_eq!(
        mode(&daemon.print_prompt(&["--flag", "tool_loading=auto"]).await),
        "off"
    );
    assert_eq!(
        mode(
            &daemon
                .print_prompt(&["--local", "--flag", "tool_loading=auto"])
                .await
        ),
        "on"
    );
    assert_eq!(
        mode(&daemon.print_prompt(&["--flag", "tool_loading=on"]).await),
        "on"
    );
    assert_eq!(
        mode(
            &daemon
                .print_prompt(&["--local", "--flag", "tool_loading=off"])
                .await
        ),
        "off"
    );
}

#[tokio::test]
async fn print_prompt_shows_the_deferred_tools_with_their_schemas() {
    let daemon = Daemon::start("").await;
    let on = daemon.print_prompt(&["--flag", "tool_loading=on"]).await;
    let names = tool_names(&on.json);
    assert!(names.contains(&"tool_search".to_string()));
    assert!(!names.contains(&"update_plan".to_string()));
    let deferred = on.json["deferred_tools"].as_array().unwrap();
    let plan = deferred
        .iter()
        .find(|tool| tool["name"] == "update_plan")
        .expect("update_plan is deferred");
    assert!(plan["description"].as_str().is_some());
    assert_eq!(plan["parameters"]["type"], "object");
    assert_eq!(on.json["tool_loading"]["mode"], "on");
    assert_eq!(
        on.json["tool_loading"]["deferred"]
            .as_array()
            .unwrap()
            .len(),
        deferred.len()
    );
    let off = daemon.print_prompt(&[]).await;
    assert_eq!(off.json["deferred_tools"], json!([]));
    assert_eq!(off.json["tool_loading"]["mode"], "off");
}

#[tokio::test]
async fn a_direct_call_to_a_deferred_tool_runs_like_call_tool() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = endpoint(vec![plan_call(), text_body("Planned.")]).await;
    let outcome = daemon
        .run(&run_args(
            "Plan it.",
            workspace.path(),
            &url,
            &["--flag", "tool_loading=on"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    // The tool is not in the list, and the call ran all the same.
    let requests = seen.lock().unwrap().clone();
    assert!(!offered(&requests[0]).contains(&"update_plan".to_string()));
    assert_eq!(out["plan"]["goal"], "fix the bug");
    assert!(!last_result(&requests[1]).starts_with("error"));
    assert_eq!(out["failed_tool_calls"], 0);
    assert_eq!(
        out["tool_loading"]["called"],
        json!([{"name": "update_plan", "call": 1}])
    );
    assert_eq!(out["tool_loading"]["searched"], json!([]));
    assert_eq!(tools_text(&requests[0]), tools_text(&requests[1]));
}

#[tokio::test]
async fn a_dropped_tool_cannot_be_found_or_run() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let variant = write(&files, "drop.toml", "[tools]\ndrop = [\"update_plan\"]\n");
    let (url, seen) = endpoint(vec![
        tool_call_body("tool_search", &json!({"names": ["update_plan"]})),
        tool_call_body(
            "call_tool",
            &json!({"name": "update_plan", "arguments": plan_arguments()}),
        ),
        plan_call(),
        text_body("Could not."),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Plan it.",
            workspace.path(),
            &url,
            &["--variant", &variant, "--flag", "tool_loading=on"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    let requests = seen.lock().unwrap().clone();
    // The search does not know it, and neither form of call runs it.
    let searched: Value = serde_json::from_str(&last_result(&requests[1])).unwrap();
    assert_eq!(searched["tools"], json!([]));
    assert_eq!(searched["unknown"][0]["name"], "update_plan");
    for request in &requests[2..] {
        assert!(
            last_result(request).contains("is not one of your tools"),
            "{}",
            last_result(request)
        );
    }
    assert_eq!(out["plan"], Value::Null);
    // The refusal is reported; dropping a tool that is only deferred warns of nothing else.
    assert_eq!(
        out["variant"]["warnings"],
        json!(["dropped tool update_plan was called and refused"])
    );
    assert!(
        !out["tool_loading"]["deferred"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "update_plan")
    );

    // With loading off the tool is hidden and refused too (it used to run).
    let (url, seen) = endpoint(vec![plan_call(), text_body("Could not.")]).await;
    let off = daemon
        .run(&run_args(
            "Plan it.",
            workspace.path(),
            &url,
            &["--variant", &variant],
        ))
        .await;
    assert_eq!(off.json["plan"], Value::Null, "{:#}", off.json);
    let requests = seen.lock().unwrap().clone();
    assert!(!offered(&requests[0]).contains(&"update_plan".to_string()));
    assert!(last_result(&requests[1]).contains("is not one of your tools"));
    assert_eq!(
        off.json["variant"]["warnings"],
        json!(["dropped tool update_plan was called and refused"])
    );
}

#[tokio::test]
async fn a_renamed_tool_is_searched_and_called_by_its_new_name_and_stored_by_the_engine_name() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let variant = write(
        &files,
        "rename.toml",
        "[tools.rename]\nupdate_plan = \"plan\"\n[tools.description]\nupdate_plan = \"Keep the checklist.\"\n",
    );
    let journal = files.path().join("events.jsonl");
    let (url, seen) = endpoint(vec![
        tool_call_body("tool_search", &json!({"names": ["plan"]})),
        tool_call_body(
            "call_tool",
            &json!({"name": "plan", "arguments": plan_arguments()}),
        ),
        text_body("Planned."),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Plan it.",
            workspace.path(),
            &url,
            &[
                "--variant",
                &variant,
                "--flag",
                "tool_loading=on",
                "--journal",
                &journal.display().to_string(),
            ],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert_eq!(out["variant"]["warnings"], json!([]));
    // The engine ran its own update_plan.
    assert_eq!(out["plan"]["goal"], "fix the bug");
    let requests = seen.lock().unwrap().clone();
    // The search description names the new name; the search result shows it with the new
    // description.
    let search = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "tool_search")
        .unwrap()["function"]["description"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        search.contains("\n- plan: Keep the checklist.\n") && !search.contains("update_plan"),
        "{search}"
    );
    let found: Value = serde_json::from_str(&last_result(&requests[1])).unwrap();
    assert_eq!(found["tools"][0]["name"], "plan");
    assert_eq!(found["tools"][0]["description"], "Keep the checklist.");
    // The earlier calls come back to the model under the new name.
    let calls = requests[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["tool_calls"].as_array())
        .flatten()
        .map(|call| call["function"].to_string())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        calls.contains("plan") && !calls.contains("update_plan"),
        "{calls}"
    );
    // The result shows the new name; the events keep the engine's.
    let loading = &out["tool_loading"];
    assert_eq!(loading["searched"], json!([{"names": ["plan"], "call": 1}]));
    assert_eq!(loading["called"], json!([{"name": "plan", "call": 2}]));
    let events = std::fs::read_to_string(&journal).unwrap();
    assert!(events.contains(r#""tool":"update_plan""#), "{events}");
    assert!(!events.contains(r#""tool":"plan""#), "{events}");
}

#[tokio::test]
async fn variant_tool_edits_reach_the_root_only() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let variant = write(
        &files,
        "edits.toml",
        "[tools]\ndrop = [\"grep\"]\n[tools.rename]\nread_file = \"view\"\n",
    );
    let root_calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&root_calls);
    let (url, seen) = endpoint_with(move |_, body| {
        let system = body["messages"][0]["content"].as_str().unwrap_or_default();
        if system.contains("Imperium subagent") {
            return text_body("The parser fails on empty input.");
        }
        match counted.fetch_add(1, Ordering::SeqCst) {
            0 => spawn_call(),
            1 => tool_call_body("await_tasks", &json!({})),
            _ => text_body("Done."),
        }
    })
    .await;
    let outcome = daemon
        .run(&run_args(
            "Look into it.",
            workspace.path(),
            &url,
            &["--variant", &variant],
        ))
        .await;
    assert_eq!(
        outcome.json["exit_reason"], "completed",
        "{:#}",
        outcome.json
    );
    let requests = seen.lock().unwrap().clone();
    let (subagent, root): (Vec<&Value>, Vec<&Value>) = requests.iter().partition(|body| {
        body["messages"][0]["content"]
            .as_str()
            .is_some_and(|system| system.contains("Imperium subagent"))
    });
    assert!(!subagent.is_empty() && !root.is_empty());
    for request in &root {
        let names = offered(request);
        assert!(names.contains(&"view".to_string()), "{names:?}");
        assert!(!names.contains(&"read_file".to_string()));
        assert!(!names.contains(&"grep".to_string()));
    }
    for request in &subagent {
        let names = offered(request);
        assert!(names.contains(&"read_file".to_string()), "{names:?}");
        assert!(names.contains(&"grep".to_string()));
        assert!(!names.contains(&"view".to_string()));
    }
}

#[tokio::test]
async fn tools_core_sets_the_core() {
    let daemon = Daemon::start("").await;
    let files = tempfile::tempdir().unwrap();
    let variant = write(
        &files,
        "core.toml",
        "[tools]\ncore = [\"read_file\", \"grep\", \"list_dir\", \"run_command\"]\n",
    );
    let preview = daemon
        .print_prompt(&["--variant", &variant, "--flag", "tool_loading=on"])
        .await;
    assert_eq!(preview.json["variant"]["warnings"], json!([]));
    let mut names = tool_names(&preview.json);
    let loaders = names.split_off(names.len() - 2);
    assert_eq!(loaders, ["tool_search", "call_tool"]);
    names.sort();
    assert_eq!(names, ["grep", "list_dir", "read_file", "run_command"]);
    let deferred: Vec<&str> = preview.json["deferred_tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for name in [
        "write_file",
        "edit_file",
        "glob",
        "update_plan",
        "spawn_agent",
    ] {
        assert!(deferred.contains(&name), "{name} in {deferred:?}");
    }
    assert!(!deferred.contains(&"read_file"));
    // A name that is not a tool warns.
    let bad = write(
        &files,
        "bad.toml",
        "[tools]\ncore = [\"nope\", \"read_file\"]\n",
    );
    let warned = daemon
        .print_prompt(&["--variant", &bad, "--flag", "tool_loading=on"])
        .await;
    assert_eq!(
        warned.json["variant"]["warnings"].as_array().unwrap().len(),
        1
    );
}

// A headless run never starts a process on this machine:
// no command, background command or writer worktree, from the root or a subagent, in any
// permission mode, and `--sandbox require` refuses the run while no throwaway sandbox exists.
// These tests pass `--sandbox none`, which refuses every command on any machine.

/// What a refused command tells the model.
const REFUSAL: &str = "Commands run only in a throwaway sandbox, and none is available here";

/// Whether this machine has a working throwaway sandbox backend (bubblewrap on Linux, Seatbelt on
/// macOS).
fn has_throwaway() -> bool {
    use imperium_sandbox::{Backend as _, RunRoot};
    let Some(root) = RunRoot::default_path().map(RunRoot::new) else {
        return false;
    };
    #[cfg(windows)]
    {
        let (program, args) = launcher();
        imperium_sandbox::AppContainer::new(root, (program, args))
            .probe()
            .is_available()
    }
    #[cfg(target_os = "macos")]
    {
        imperium_sandbox::Seatbelt::discover(root)
            .probe()
            .is_available()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        imperium_sandbox::Bubblewrap::discover(root)
            .probe()
            .is_available()
    }
}

/// What starts an AppContainer command for the daemon these tests run in-process: the built
/// `imperium`, since a test binary cannot be a launcher.
fn launcher() -> (std::path::PathBuf, Vec<std::ffi::OsString>) {
    (
        env!("CARGO_BIN_EXE_imperium").into(),
        ["sandbox", "exec", "--"]
            .map(std::ffi::OsString::from)
            .to_vec(),
    )
}

/// A command that never ends, for `cmd`, which has no `sleep`.
const SPIN: &str = "for /L %i in (0,0,1) do @rem";

/// `sh` on Unix, `cmd` on Windows: a throwaway command runs in the host's shell.
fn shell_script<'a>(unix: &'a str, windows: &'a str) -> &'a str {
    if cfg!(windows) { windows } else { unix }
}

/// `extra`, with `--sandbox none` first: every command is refused, and the working folder is the
/// workspace itself, the same for every run (a copy's folder is new each time, which a replayed
/// tape would see).
fn refusing(extra: &[&'static str]) -> Vec<&'static str> {
    let mut list = vec!["--sandbox", "none"];
    list.extend_from_slice(extra);
    list
}

fn command_script(arguments: &Value) -> Vec<String> {
    vec![tool_call_body("run_command", arguments), text_body("Done.")]
}

#[tokio::test]
async fn full_mode_runs_no_command_on_the_host() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = endpoint(command_script(&json!({"command": "echo x > marker"}))).await;
    let outcome = daemon
        .run(&run_args(
            "Write the marker.",
            workspace.path(),
            &url,
            &refusing(&["--permission-mode", "full"]),
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert!(!workspace.path().join("marker").exists());
    assert_eq!(out["failed_tool_calls"], 1, "{out:#}");
    // Refused at the spawn point, not asked.
    assert_eq!(out["permission_requests"], json!([]));
    let requests = seen.lock().unwrap().clone();
    let result = last_result(requests.last().unwrap());
    assert!(result.contains(REFUSAL), "{result}");
    // The JSON says why.
    assert_eq!(out["sandbox"]["mode"], "none", "{out:#}");
    assert_eq!(out["sandbox"]["available"], false);
    assert!(out["sandbox"]["reason"].is_string(), "{out:#}");
    assert_eq!(out["sandbox"]["backend"], Value::Null);
}

#[tokio::test]
async fn a_background_command_is_refused_too() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = endpoint(command_script(
        &json!({"command": "echo x > marker", "background": true}),
    ))
    .await;
    let outcome = daemon
        .run(&run_args(
            "Start the marker writer.",
            workspace.path(),
            &url,
            &refusing(&["--permission-mode", "full"]),
        ))
        .await;
    assert_eq!(
        outcome.json["exit_reason"], "completed",
        "{:#}",
        outcome.json
    );
    assert_eq!(outcome.json["failed_tool_calls"], 1);
    let requests = seen.lock().unwrap().clone();
    let result = last_result(requests.last().unwrap());
    assert!(result.contains(REFUSAL), "{result}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!workspace.path().join("marker").exists());
}

fn is_subagent(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.contains("Imperium subagent"))
}

fn tool_results(body: &Value) -> usize {
    body["messages"].as_array().map_or(0, |messages| {
        messages
            .iter()
            .filter(|message| message["role"] == "tool")
            .count()
    })
}

/// An endpoint whose root delegates with `spawn` and then waits, and whose subagents call
/// `run_command` with `subagent` (when given) and finish once they have a tool result.
async fn delegating_endpoint(spawn: Value, subagent: Option<Value>) -> (String, Seen) {
    endpoint_with(move |_, body| {
        let results = tool_results(body);
        if is_subagent(body) {
            return match (&subagent, results) {
                (Some(call), 0) => tool_call_body("run_command", call),
                _ => text_body("The subagent is done."),
            };
        }
        match results {
            0 => tool_call_body("spawn_agent", &spawn),
            1 => tool_call_body("await_tasks", &json!({})),
            _ => text_body("Done."),
        }
    })
    .await
}

#[tokio::test]
async fn a_subagents_command_is_refused_in_full_mode() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = delegating_endpoint(
        // Not a writer: under `--sandbox none` the folder is read-only, so none starts.
        json!({"brief": "Write the marker file in the project folder."}),
        Some(json!({"command": "echo x > marker"})),
    )
    .await;
    let outcome = daemon
        .run(&run_args(
            "Delegate the marker.",
            workspace.path(),
            &url,
            &refusing(&["--permission-mode", "full"]),
        ))
        .await;
    assert_eq!(
        outcome.json["exit_reason"], "completed",
        "{:#}",
        outcome.json
    );
    assert!(!workspace.path().join("marker").exists());
    let requests = seen.lock().unwrap().clone();
    let refused = requests
        .iter()
        .filter(|body| is_subagent(body))
        .any(|body| last_result(body).contains(REFUSAL));
    assert!(
        refused,
        "no subagent request carried the refusal: {requests:#?}"
    );
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Imperium Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[tokio::test]
async fn a_write_delegation_makes_no_worktree_or_branch_in_the_host_repository() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    git(workspace.path(), &["init", "--quiet"]);
    std::fs::write(workspace.path().join("README.md"), "project\n").unwrap();
    git(workspace.path(), &["add", "README.md"]);
    git(workspace.path(), &["commit", "--quiet", "-m", "first"]);
    let worktrees = git(workspace.path(), &["worktree", "list", "--porcelain"]);
    let branches = git(workspace.path(), &["branch", "--list", "--all"]);
    let (url, seen) = delegating_endpoint(
        json!({"brief": "Edit the README.", "access": "write"}),
        None,
    )
    .await;
    let outcome = daemon
        .run(&run_args(
            "Delegate the edit.",
            workspace.path(),
            &url,
            &["--permission-mode", "full"],
        ))
        .await;
    assert_eq!(
        outcome.json["exit_reason"], "completed",
        "{:#}",
        outcome.json
    );
    // The writer ran, in the session's own folder.
    assert!(seen.lock().unwrap().iter().any(is_subagent));
    assert_eq!(
        git(workspace.path(), &["worktree", "list", "--porcelain"]),
        worktrees
    );
    assert_eq!(
        git(workspace.path(), &["branch", "--list", "--all"]),
        branches
    );
}

#[tokio::test]
async fn preview_servers_are_not_offered() {
    let daemon = Daemon::start("").await;
    let preview = daemon.print_prompt(&[]).await;
    let names = tool_names(&preview.json);
    assert!(names.iter().any(|name| name == "run_command"), "{names:?}");
    for name in ["preview_open", "preview_close"] {
        assert!(
            !names.iter().any(|offered| offered == name),
            "{name} in {names:?}"
        );
    }
}

#[tokio::test]
async fn require_refuses_the_run_before_any_model_call() {
    if has_throwaway() {
        // `require` is met here; its refusal is the core's `throwaway` tests'.
        return;
    }
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let mut client = daemon.client().await;
    let before = environment_folders(&mut client).await;
    let (url, seen) = endpoint(command_script(&json!({"command": "echo x > marker"}))).await;
    let outcome = daemon
        .run(&run_args(
            "Write the marker.",
            workspace.path(),
            &url,
            &[
                "--json",
                "--sandbox",
                "require",
                "--permission-mode",
                "full",
            ],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(outcome.code, 4, "{out:#}");
    assert_eq!(out["exit_reason"], "sandbox_unavailable");
    assert_eq!(out["schema_version"], 3);
    assert_eq!(out["sandbox"]["mode"], "require");
    assert_eq!(out["sandbox"]["available"], false);
    assert!(out["sandbox"]["reason"].is_string(), "{out:#}");
    assert!(seen.lock().unwrap().is_empty(), "the model was called");
    assert!(!workspace.path().join("marker").exists());
    // Refused before a session or an environment was made for the folder.
    assert_eq!(environment_folders(&mut client).await, before);
}

#[tokio::test]
async fn none_makes_no_sandbox_and_still_refuses_commands() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, _) = endpoint(command_script(&json!({"command": "echo x > marker"}))).await;
    let outcome = daemon
        .run(&run_args(
            "Write the marker.",
            workspace.path(),
            &url,
            &["--sandbox", "none", "--permission-mode", "full"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(outcome.code, 0, "{out:#}");
    assert_eq!(out["sandbox"]["mode"], "none");
    assert_eq!(out["sandbox"]["available"], false);
    assert_eq!(out["failed_tool_calls"], 1);
    assert!(!workspace.path().join("marker").exists());
}

/// A daemon that answers the handshake as protocol 0.76 (before the sandbox) and records every
/// other method it is asked, answering each with an error.
async fn old_daemon() -> (DaemonEndpoint, Arc<Mutex<Vec<String>>>) {
    old_daemon_at(76).await
}

/// As [`old_daemon`], speaking protocol 0.`minor`.
async fn old_daemon_at(minor: u32) -> (DaemonEndpoint, Arc<Mutex<Vec<String>>>) {
    use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};

    async fn answer(mut socket: WebSocket, asked: Arc<Mutex<Vec<String>>>, minor: u32) {
        while let Some(Ok(Message::Text(text))) = socket.recv().await {
            let request: Value = serde_json::from_str(text.as_str()).unwrap();
            let method = request["method"].as_str().unwrap_or_default().to_string();
            let reply = if method == "system.handshake" {
                json!({"jsonrpc": "2.0", "id": request["id"], "result": {
                    "daemon": {"name": "imperium-core", "version": "old"},
                    "protocol": {"major": 0, "minor": minor},
                    "server": false,
                }})
            } else {
                asked.lock().unwrap().push(method);
                json!({"jsonrpc": "2.0", "id": request["id"],
                    "error": {"code": -32601, "message": "not here"}})
            };
            if socket
                .send(Message::Text(reply.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    }

    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let recorded = Arc::clone(&asked);
    let app = Router::new().route(
        "/rpc",
        axum::routing::get(move |upgrade: WebSocketUpgrade| {
            let recorded = Arc::clone(&recorded);
            async move { upgrade.on_upgrade(move |socket| answer(socket, recorded, minor)) }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = DaemonEndpoint {
        url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
        token: "token".into(),
        pid: std::process::id(),
        socket: None,
        protocol: imperium_protocol::ProtocolVersion { major: 0, minor },
    };
    tokio::spawn(async move { axum::serve(listener, app).await });
    (endpoint, asked)
}

#[tokio::test]
async fn a_daemon_older_than_the_sandbox_is_refused_before_any_call() {
    let (old, asked) = old_daemon().await;
    let mut client = Client::connect(&old, command_peer()).await.unwrap();
    assert_eq!(client.daemon().protocol.minor, 76);
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = endpoint(command_script(&json!({"command": "echo x > marker"}))).await;
    let outcome = run(
        &mut client,
        args(&run_args(
            "Write the marker.",
            workspace.path(),
            &url,
            &["--permission-mode", "full"],
        )),
    )
    .await
    .unwrap();
    let out = &outcome.json;
    assert_eq!(outcome.code, 4, "{out:#}");
    assert_eq!(out["exit_reason"], "sandbox_unavailable");
    assert_eq!(out["sandbox"]["available"], false);
    let error = out["error"].as_str().unwrap();
    assert!(error.contains("restart or upgrade the daemon"), "{error}");
    assert!(error.contains("0.76"), "{error}");
    // Nothing but the handshake reached the daemon, and no model was called.
    assert_eq!(*asked.lock().unwrap(), Vec::<String>::new());
    assert!(seen.lock().unwrap().is_empty());
    assert!(!workspace.path().join("marker").exists());
}

/// A daemon that predates session modes would drop `--mode` unread and run the default loop.
#[tokio::test]
async fn a_daemon_older_than_session_modes_refuses_mode_before_any_call() {
    let minor = imperium_protocol::methods::SESSION_MODE_PROTOCOL.minor - 1;
    let (old, asked) = old_daemon_at(minor).await;
    let mut client = Client::connect(&old, command_peer()).await.unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = endpoint(command_script(&json!({"command": "echo x"}))).await;
    let error = run(
        &mut client,
        args(&run_args(
            "Say hello.",
            workspace.path(),
            &url,
            &["--mode", "code"],
        )),
    )
    .await
    .expect_err("refused");
    let error = error.to_string();
    assert!(error.contains("would ignore --mode"), "{error}");
    assert!(error.contains("restart or upgrade the daemon"), "{error}");
    assert!(!error.contains("  "), "{error}");
    assert_eq!(*asked.lock().unwrap(), Vec::<String>::new());
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_evaluation_in_a_remote_runtime_is_refused_up_front() {
    let daemon = Daemon::start("").await;
    let mut client = daemon.client().await;
    let env = client
        .call::<EnvironmentCreate>(EnvironmentCreateParams {
            name: "Box".into(),
            folders: vec!["/srv/app".into()],
            runtime: Some(EnvironmentRuntime::Ssh {
                host: "me@box".into(),
            }),
            ..EnvironmentCreateParams::default()
        })
        .await
        .unwrap();
    let mut params = eval_params(std::path::Path::new("/srv/app"));
    params.environment_id = Some(env.id);
    params.project_dir = None;
    match client.call::<SessionEvalCreate>(params).await.unwrap_err() {
        imperium_cli::client::ClientError::Rpc(error) => {
            assert_eq!(error.code, codes::INVALID_PARAMS, "{error:?}");
            assert!(
                error
                    .message
                    .contains("an evaluation session starts no process on this machine"),
                "{}",
                error.message
            );
        }
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

/// A run that names only a folder takes the environment that has it: a remote one is refused all
/// the same. The folder is under Cargo's scratch folder, on the drive the tests run from, so that
/// its path without the drive names it too.
#[tokio::test]
async fn a_folder_of_a_remote_environment_is_refused_before_it_is_copied() {
    let daemon = Daemon::start("").await;
    let mut client = daemon.client().await;
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let written = folder.path().to_str().unwrap().replace('\\', "/");
    let posix = written
        .split_once(':')
        .map_or(written.as_str(), |(_, rest)| rest);
    client
        .call::<EnvironmentCreate>(EnvironmentCreateParams {
            name: "Box".into(),
            folders: vec![posix.into()],
            runtime: Some(EnvironmentRuntime::Ssh {
                host: "me@box".into(),
            }),
            ..EnvironmentCreateParams::default()
        })
        .await
        .unwrap();
    let params = eval_params(folder.path());
    match client.call::<SessionEvalCreate>(params).await.unwrap_err() {
        imperium_cli::client::ClientError::Rpc(error) => {
            assert!(
                error
                    .message
                    .contains("an evaluation session starts no process on this machine"),
                "{}",
                error.message
            );
        }
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

// ---- Ratio harnesses ----

/// The user's configuration that lets a run take a Ratio harness.
const RATIO_ON: &str = "[ratio]\nenabled = true";
const RATIO_OFF: &str = "[ratio]\nenabled = false";

fn harnesses_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses")
}

/// Consul's replies for a clean review: every method finds nothing.
fn consul_reply(body: &Value) -> String {
    let request = body.to_string();
    let reply = if request.contains("Copy out what can be re-checked") {
        r#"{"arithmetic": []}"#
    } else if request.contains("Copy out each claim") {
        r#"{"claims": []}"#
    } else if request.contains("Name the strongest alternative") {
        "none"
    } else {
        r#"{"findings": []}"#
    };
    text_body(reply)
}

/// The tool results the model was sent in a request, by call id.
fn paired_results(body: &Value) -> Vec<(String, String)> {
    body["messages"]
        .as_array()
        .map(|m| {
            m.iter()
                .filter(|m| m["role"] == "tool")
                .map(|m| {
                    (
                        m["tool_call_id"].as_str().unwrap_or_default().to_owned(),
                        m["content"].as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `imperium run --headless --harness emperor` runs Emperor's loop on the scripted endpoint:
/// the model is offered the agent's tools, its calls are dispatched through the agent's own
/// path (a read runs; a command is refused, with no throwaway sandbox for a headless run), each
/// result goes back paired with its call, and the turn ends with the model's answer.
#[tokio::test]
async fn ratio_emperor_runs_a_real_loop_headless() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, seen) = endpoint_with(|_, body| {
        let offered = body["tools"].as_array().is_some_and(|t| !t.is_empty());
        if !offered {
            // Consul's reviews (on their own conversations, with no tools).
            return consul_reply(body);
        }
        match paired_results(body).len() {
            0 => tool_call_body("read_file", &json!({"path": "notes.txt"})),
            1 => tool_call_body("run_command", &json!({"command": "echo hi"})),
            _ => text_body("The notes say hello."),
        }
    })
    .await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "hello from the notes\n").unwrap();
    let outcome = daemon
        .run(&run_args(
            "What do the notes say?",
            workspace.path(),
            &url,
            &refusing(&[
                "--json",
                "--context-tokens",
                "32768",
                "--harness",
                "emperor",
                "--model-alias",
                "princeps=root",
            ]),
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(outcome.code, 0, "{out:#}");
    assert_eq!(out["harness"]["name"], "user:emperor", "{out:#}");
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    let reply = out["final_reply"].as_str().unwrap_or_default();
    assert!(reply.starts_with("The notes say hello."), "{reply}");
    let seen = seen.lock().unwrap();
    let main: Vec<&Value> = seen
        .iter()
        .filter(|b| b["tools"].as_array().is_some_and(|t| !t.is_empty()))
        .collect();
    // The refused command is a denial, not a failed call: nothing ran, so Emperor reports no
    // unreviewed change and asks for no further reply.
    assert_eq!(main.len(), 3, "three model calls on the main conversation");
    assert!(!reply.contains("not reviewed"), "{reply}");
    let offered = tool_names(main[0]);
    assert!(offered.iter().any(|n| n == "read_file"), "{offered:?}");
    let results = paired_results(main[2]);
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0].0, "call-read_file");
    assert!(results[0].1.contains("hello from the notes"), "{results:?}");
    assert_eq!(results[1].0, "call-run_command");
    assert!(
        !results[1].1.contains("\nhi") && !results[1].1.starts_with("hi"),
        "the command did not run: {results:?}"
    );
}

/// `imperium run` with `list` as its arguments, its error kept.
async fn try_run(daemon: &Daemon, list: &[String]) -> anyhow::Result<Outcome> {
    let mut client = daemon.client().await;
    run(&mut client, args(list)).await
}

/// `imperium run --headless --json --harness consul` reviews the H2 plan
/// fixture through the daemon's agent loop against a scripted endpoint, and the JSON names the
/// package with the registry's IR hash.
#[tokio::test]
async fn ratio_consul_reviews_the_h2_plan_headless() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, seen) = endpoint_with(|_, body| consul_reply(body)).await;
    let workspace = tempfile::tempdir().unwrap();
    let task = harnesses_dir().join("consul/fixtures/h2-plan.json");
    let outcome = daemon
        .run(&run_args(
            &task.display().to_string(),
            workspace.path(),
            &url,
            &[
                "--json",
                "--context-tokens",
                "32768",
                "--harness",
                "consul",
                "--model-alias",
                "princeps=root",
            ],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(outcome.code, 0, "{out:#}");
    assert_eq!(out["schema_version"], 3);
    assert_eq!(out["harness"]["name"], "user:consul");
    assert_eq!(out["harness"]["version"], "0.2.0");
    assert_eq!(out["harness"]["source"], "user (shipped)");
    let registry = imperium_core::harnesses::resolve("user:consul", &daemon.config_dir())
        .expect("the registry resolves Consul");
    assert_eq!(out["harness"]["hash"], registry.program.hash.as_str());
    let reply = out["final_reply"].as_str().expect("Consul's reply");
    let critique: Value = serde_json::from_str(reply).expect("a JSON critique");
    assert_eq!(critique["failed"], json!([]), "{critique}");
    assert_eq!(
        critique["methods"].as_array().unwrap().len(),
        7,
        "{critique}"
    );
    assert_eq!(
        seen.lock().unwrap().len(),
        6,
        "one call per method, but none for grounding: the plan cites no URL"
    );
    assert_eq!(out["ratio"]["labels"]["consul_persona"], "on");
    assert_eq!(out["exit_reason"], "completed");
}

/// Runs Emperor headless with the user's `config`, through one plan update and Consul's review of
/// it, with `critic` aliased to another model of the endpoint. The model ids asked of Emperor's own
/// loop, and the requests of Consul's calls (the ones that offer no tool).
async fn emperor_reviewing_a_plan(config: &str) -> (Vec<String>, Vec<Value>) {
    let daemon = Daemon::start(&format!("{RATIO_ON}\n{config}")).await;
    let (url, seen) = endpoint_with(|_, body| {
        if body["tools"].as_array().is_none_or(|t| t.is_empty()) {
            return consul_reply(body);
        }
        if paired_results(body).is_empty() {
            let plan = json!({"goal": "Tidy the shelf", "steps": [
                {"title": "1. Sort the books", "status": "in_progress"}
            ]});
            return tool_call_body("update_plan", &plan);
        }
        text_body("Done.")
    })
    .await;
    let workspace = tempfile::tempdir().unwrap();
    // `url` ends in `#<the run's model id>`; the alias names another model on the same endpoint.
    let base = url.split('#').next().unwrap();
    let alias = format!("critic={base}#critic-model");
    let mut extra: Vec<&str> = refusing(&[
        "--json",
        "--context-tokens",
        "32768",
        "--harness",
        "emperor",
        "--model-alias",
        "princeps=root",
    ]);
    extra.extend(["--model-alias", &alias]);
    let outcome = daemon
        .run(&run_args("Tidy the shelf.", workspace.path(), &url, &extra))
        .await;
    assert_eq!(outcome.json["final_reply"], "Done.", "{:#}", outcome.json);
    let (consul, own): (Vec<Value>, Vec<Value>) = seen
        .lock()
        .unwrap()
        .clone()
        .into_iter()
        .partition(|body| body["tools"].as_array().is_none_or(|t| t.is_empty()));
    assert!(!consul.is_empty(), "Consul reviewed the plan");
    let own = own
        .iter()
        .map(|b| b["model"].as_str().unwrap_or_default().to_owned())
        .collect();
    (own, consul)
}

/// Emperor's `consul_model` setting names the model of every Consul call, resolved by
/// `--model-alias`; unset, Consul asks for `princeps`, here the run's own model.
#[tokio::test]
async fn emperors_consul_calls_ask_for_the_consul_model_setting() {
    let (own, consul) = emperor_reviewing_a_plan("").await;
    assert!(consul.iter().all(|b| b["model"] == own[0].as_str()));

    let setting = "[harness.settings.\"user:emperor\"]\nconsul_model = \"critic\"";
    let (own, consul) = emperor_reviewing_a_plan(setting).await;
    assert!(own.iter().all(|m| m != "critic-model"), "{own:?}");
    assert!(consul.iter().all(|b| b["model"] == "critic-model"));
}

/// Consul's `skip_method` setting leaves one method out of a headless review, and only there.
#[tokio::test]
async fn consuls_skip_method_setting_leaves_one_method_out_of_a_headless_review() {
    let setting =
        |name: &str| format!("[harness.settings.\"user:consul\"]\nskip_method = \"{name}\"");
    let rivals = "Name the strongest alternative";
    let task = harnesses_dir().join("consul/fixtures/h2-plan.json");
    let task = task.display().to_string();
    let workspace = tempfile::tempdir().unwrap();
    let review = |url: &str| {
        run_args(
            &task,
            workspace.path(),
            url,
            &[
                "--json",
                "--context-tokens",
                "32768",
                "--harness",
                "consul",
                "--model-alias",
                "princeps=root",
            ],
        )
    };

    let daemon = Daemon::start(&format!("{RATIO_ON}\n{}", setting("rivals"))).await;
    let (url, seen) = endpoint_with(|_, body| consul_reply(body)).await;
    let out = try_run(&daemon, &review(&url)).await.expect("runs").json;
    let reply = out["final_reply"].as_str().expect("Consul's reply");
    let critique: Value = serde_json::from_str(reply).expect("a JSON critique");
    let methods = critique["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 6, "{critique}");
    assert!(!methods.iter().any(|m| m == "rivals"), "{critique}");
    let asked = seen.lock().unwrap().clone();
    assert!(!asked.iter().any(|b| b.to_string().contains(rivals)));

    let wrong = Daemon::start(&format!("{RATIO_ON}\n{}", setting("nope"))).await;
    let (url, seen) = endpoint_with(|_, body| consul_reply(body)).await;
    let said = match try_run(&wrong, &review(&url)).await {
        Ok(outcome) => outcome.json.to_string(),
        Err(error) => format!("{error:#}"),
    };
    assert!(said.contains("names no method of Consul"), "{said}");
    assert!(seen.lock().unwrap().is_empty(), "no model was called");

    // Emperor's calls still run every method.
    let (_, consul) = emperor_reviewing_a_plan(&setting("rivals")).await;
    assert!(consul.iter().any(|b| b.to_string().contains(rivals)));
}

/// Consul's `sample_methods` setting asks a method three times in a headless review, read from the
/// user's own configuration only, and no review that gates work reads it.
#[tokio::test]
async fn consuls_sample_methods_setting_is_the_users_own_and_for_the_headless_entry_only() {
    let setting =
        |names: &str| format!("[harness.settings.\"user:consul\"]\nsample_methods = \"{names}\"");
    let warrant = "does a rule actually license";
    let task = harnesses_dir().join("consul/fixtures/h2-plan.json");
    let task = task.display().to_string();
    let workspace = tempfile::tempdir().unwrap();
    let review = |url: &str, workspace: &std::path::Path| {
        run_args(
            &task,
            workspace,
            url,
            &[
                "--json",
                "--context-tokens",
                "32768",
                "--harness",
                "consul",
                "--model-alias",
                "princeps=root",
            ],
        )
    };
    let asked_of = |requests: &[Value], phrase: &str| {
        requests
            .iter()
            .filter(|b| b.to_string().contains(phrase))
            .count()
    };

    let daemon = Daemon::start(&format!("{RATIO_ON}\n{}", setting("warrant"))).await;
    let (url, seen) = endpoint_with(|_, body| consul_reply(body)).await;
    try_run(&daemon, &review(&url, workspace.path()))
        .await
        .expect("runs");
    let sampled = seen.lock().unwrap().clone();
    assert_eq!(asked_of(&sampled, warrant), 3);
    assert_eq!(asked_of(&sampled, "what defeats"), 1);
    // The first asking is greedy; the second and third are warmer, at RETRY_TEMPERATURE.
    let mut warmth: Vec<f64> = sampled
        .iter()
        .filter(|b| b.to_string().contains(warrant))
        .map(|b| b["temperature"].as_f64().expect("a temperature"))
        .collect();
    warmth.sort_by(f64::total_cmp);
    assert_eq!(warmth, [0.0, 0.4, 0.4]);

    // An environment's configuration is not the user's own.
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join(".imperium")).unwrap();
    std::fs::write(
        repo.path().join(".imperium/config.toml"),
        setting("warrant"),
    )
    .unwrap();
    let plain = Daemon::start(RATIO_ON).await;
    let (url, seen) = endpoint_with(|_, body| consul_reply(body)).await;
    try_run(&plain, &review(&url, repo.path()))
        .await
        .expect("runs");
    let unsampled = seen.lock().unwrap().clone();
    assert_eq!(asked_of(&unsampled, warrant), 1);
    assert_eq!(unsampled.len() + 2, sampled.len());

    for name in ["warrant,grounding", "delta"] {
        let wrong = Daemon::start(&format!("{RATIO_ON}\n{}", setting(name))).await;
        let (url, seen) = endpoint_with(|_, body| consul_reply(body)).await;
        let said = match try_run(&wrong, &review(&url, workspace.path())).await {
            Ok(outcome) => outcome.json.to_string(),
            Err(error) => format!("{error:#}"),
        };
        assert!(
            said.contains("can be sampled")
                && said.contains(
                    "critical_questions, warrant, defeaters, counter_model, coherence, granularity, precedent"
                ),
            "{said}"
        );
        assert!(seen.lock().unwrap().is_empty(), "no model was called");
    }

    // Emperor's calls ask each method as before.
    let (_, gated) = emperor_reviewing_a_plan(&setting("warrant")).await;
    let (_, control) = emperor_reviewing_a_plan("").await;
    assert_eq!(asked_of(&gated, warrant), asked_of(&control, warrant));
}

/// The run's harness refused: `ratio.enabled` off in the user's configuration, or on in an
/// environment's configuration only, or turned off by the environment's.
#[tokio::test]
async fn a_harness_needs_ratio_enabled_in_the_users_own_configuration() {
    let (url, seen) = endpoint(vec![text_body("x")]).await;
    let refused = |error: anyhow::Error, needle: &str| {
        let message = format!("{error:#}");
        assert!(
            message.contains("ratio.enabled") && message.contains(needle),
            "{message}"
        );
    };
    let off = Daemon::start(RATIO_OFF).await;
    let workspace = tempfile::tempdir().unwrap();
    let list = run_args(
        "Review this.",
        workspace.path(),
        &url,
        &["--harness", "consul"],
    );
    refused(try_run(&off, &list).await.expect_err("refused"), "your own");

    // An environment's configuration cannot turn it on.
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join(".imperium")).unwrap();
    std::fs::write(repo.path().join(".imperium/config.toml"), RATIO_ON).unwrap();
    let list = run_args("Review this.", repo.path(), &url, &["--harness", "consul"]);
    refused(try_run(&off, &list).await.expect_err("refused"), "your own");

    // And it can turn it off.
    let on = Daemon::start(RATIO_ON).await;
    let narrowed = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(narrowed.path().join(".imperium")).unwrap();
    std::fs::write(
        narrowed.path().join(".imperium/config.toml"),
        "[ratio]\nenabled = false",
    )
    .unwrap();
    let list = run_args(
        "Review this.",
        narrowed.path(),
        &url,
        &["--harness", "consul"],
    );
    refused(
        try_run(&on, &list).await.expect_err("refused"),
        "environment",
    );
    assert!(seen.lock().unwrap().is_empty(), "no model was called");
}

/// `--model-alias` resolves only to the run's own endpoint.
#[tokio::test]
async fn a_model_alias_reaches_only_the_runs_own_endpoint() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, seen) = endpoint(vec![text_body("x")]).await;
    let workspace = tempfile::tempdir().unwrap();
    for target in [
        "openai:gpt-5",
        "http://elsewhere.invalid/v1#m",
        "anthropic:claude",
    ] {
        let alias = format!("princeps={target}");
        let list = run_args(
            "Review this.",
            workspace.path(),
            &url,
            &["--harness", "consul", "--model-alias", &alias],
        );
        let error = try_run(&daemon, &list).await.expect_err("refused");
        assert!(
            format!("{error:#}").contains("run's own endpoint"),
            "{target}: {error:#}"
        );
    }
    assert!(seen.lock().unwrap().is_empty(), "no model was called");
}

const PROBE: &str = r#"meta { name: "probe", version: "0.1.0", description: "A one-call harness for imperium run's tests" }

const PROBE_MODEL: ModelRef = "princeps"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: PROBE_MODEL }
{
  let said = model.generate(prompt {
    system "Answer in one word."
    data turn.message as "question"
  })
  { text: said, status: ReplyStatus.done }
}
"#;

/// A `--model-alias` to another model of the endpoint is priced from that model's own card, not
/// the run's: the run's prices apply to its own model only.
#[tokio::test]
async fn a_model_alias_to_another_model_is_not_priced_as_the_runs_model() {
    let daemon = Daemon::start(RATIO_ON).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.ratio");
    std::fs::write(&file, PROBE).unwrap();
    let file_arg = file.display().to_string();
    let cost_with = |target: String| {
        let (daemon, file_arg) = (&daemon, file_arg.clone());
        async move {
            let (url, _) = endpoint(vec![text_body("yes")]).await;
            let alias = format!("princeps={}", target.replace("{url}", &url));
            let workspace = tempfile::tempdir().unwrap();
            let list = run_args(
                "Is it on?",
                workspace.path(),
                &url,
                &[
                    "--json",
                    "--harness",
                    &file_arg,
                    "--model-alias",
                    &alias,
                    "--price-in",
                    "1",
                    "--price-out",
                    "2",
                ],
            );
            let out = try_run(daemon, &list).await.expect("runs").json;
            assert_eq!(out["final_reply"], "yes", "{out:#}");
            out["ledger"]["total"]["cost_usd"].as_f64().unwrap()
        }
    };
    let own = cost_with("root".to_owned()).await;
    assert!(own > 0.0, "the run's own model is priced: {own}");
    let other = cost_with("{url}-other".to_owned()).await;
    assert_eq!(other, 0.0, "another model has no price of the run's");
}

/// Runs the harness file `path` and returns the run's JSON.
async fn run_file(daemon: &Daemon, url: &str, path: &std::path::Path) -> anyhow::Result<Value> {
    let workspace = tempfile::tempdir().unwrap();
    let list = run_args(
        "Is it on?",
        workspace.path(),
        url,
        &[
            "--harness",
            &path.display().to_string(),
            "--model-alias",
            "princeps=root",
        ],
    );
    try_run(daemon, &list).await.map(|outcome| outcome.json)
}

/// A file loaded by path has a project's trust; under `<config>/harnesses/` the user's, judged on
/// its canonical path, so `<config>/harnesses/../probe.ratio` is outside.
#[tokio::test]
async fn a_harness_file_has_project_trust_unless_it_is_in_the_users_harness_folder() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, _) = endpoint(vec![text_body("yes")]).await;
    let elsewhere = tempfile::tempdir().unwrap();
    let file = elsewhere.path().join("probe.ratio");
    std::fs::write(&file, PROBE).unwrap();
    let out = run_file(&daemon, &url, &file).await.expect("runs");
    assert_eq!(out["harness"]["name"], "project:probe", "{out:#}");
    assert_eq!(out["harness"]["source"], "project");
    assert_eq!(out["final_reply"], "yes");

    let folder = daemon.config_dir().join("harnesses");
    std::fs::create_dir_all(folder.join("mine")).unwrap();
    let mine = folder.join("mine/probe.ratio");
    std::fs::write(&mine, PROBE).unwrap();
    let out = run_file(&daemon, &url, &mine).await.expect("runs");
    assert_eq!(out["harness"]["name"], "user:probe", "{out:#}");
    assert_eq!(out["harness"]["source"], "user");

    std::fs::write(daemon.config_dir().join("probe.ratio"), PROBE).unwrap();
    let outside = folder.join("..").join("probe.ratio");
    let out = run_file(&daemon, &url, &outside).await.expect("runs");
    assert_eq!(out["harness"]["source"], "project", "{out:#}");
}

/// A file reached through a symbolic link inside `<config>/harnesses/` is refused.
#[cfg(unix)]
#[tokio::test]
async fn a_harness_file_reached_through_a_link_is_refused() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, seen) = endpoint(vec![text_body("yes")]).await;
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("probe.ratio"), PROBE).unwrap();
    let folder = daemon.config_dir().join("harnesses");
    std::fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), folder.join("linked")).unwrap();
    std::os::unix::fs::symlink(
        elsewhere.path().join("probe.ratio"),
        folder.join("probe.ratio"),
    )
    .unwrap();
    for path in [
        folder.join("linked/probe.ratio"),
        folder.join("probe.ratio"),
    ] {
        let error = run_file(&daemon, &url, &path).await.expect_err("refused");
        assert!(format!("{error:#}").contains("link"), "{error:#}");
    }
    assert!(seen.lock().unwrap().is_empty(), "no model was called");
}

// ---- Ratio tapes and settings ----

/// A harness turn recorded with `--ratio-tape` replays from the tape with no request to the
/// endpoint and the same reply; a tape edited by one byte is refused before the run starts.
#[tokio::test]
async fn a_recorded_harness_turn_replays_without_a_model_call() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, seen) = endpoint(vec![text_body("yes")]).await;
    let workspace = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.ratio");
    std::fs::write(&file, GREETER).unwrap();
    let file_arg = file.display().to_string();
    let tape = dir.path().join("t.jsonl");
    let tape_arg = tape.display().to_string();
    let run_with = |url: &str, mode: &str| {
        run_args(
            "Is it on?",
            workspace.path(),
            url,
            &[
                "--json",
                "--harness",
                &file_arg,
                "--model-alias",
                "princeps=root",
                "--ratio-tape",
                &tape_arg,
                "--ratio-tape-mode",
                mode,
            ],
        )
    };
    let recorded = daemon.run(&run_with(&url, "record")).await;
    assert_eq!(recorded.code, 0, "{:#}", recorded.json);
    assert_eq!(recorded.json["final_reply"], "yes none");
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(tape.is_file(), "the tape was written");

    let (quiet, asked) = endpoint(vec![text_body("never")]).await;
    let replayed = daemon.run(&run_with(&quiet, "replay")).await;
    assert_eq!(replayed.code, 0, "{:#}", replayed.json);
    assert_eq!(replayed.json["final_reply"], recorded.json["final_reply"]);
    assert!(asked.lock().unwrap().is_empty(), "a replay calls no model");

    // One byte changed in the tape's body.
    let text = std::fs::read_to_string(&tape).unwrap();
    let at = text.find('\n').unwrap() + 20;
    let mut bytes = text.into_bytes();
    bytes[at] = if bytes[at] == b'a' { b'b' } else { b'a' };
    std::fs::write(&tape, bytes).unwrap();
    let error = try_run(&daemon, &run_with(&quiet, "replay"))
        .await
        .expect_err("refused");
    assert!(format!("{error:#}").contains("was refused"), "{error:#}");
    assert!(asked.lock().unwrap().is_empty(), "no model was called");
}

const GREETER: &str = r#"meta { name: "probe", version: "0.1.0", description: "A harness that reads a setting, for imperium run's tests" }

const PROBE_MODEL: ModelRef = "princeps"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: PROBE_MODEL }
{
  let said = model.generate(prompt {
    system "Answer in one word."
    data turn.message as "question"
  })
  let greeting = meta.setting("greeting").unwrap_or("none")
  { text: "{said} {greeting}", status: ReplyStatus.done }
}
"#;

/// `meta.setting` reads the user's `[harness.settings]` only: a key set in an environment's
/// configuration alone is `none`, with a notice; and a replay answers from the tape, whatever the
/// configuration says now.
#[tokio::test]
async fn meta_setting_comes_from_the_users_config_and_replays_from_the_tape() {
    let (url, _) = endpoint(vec![text_body("yes")]).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("probe.ratio");
    std::fs::write(&file, GREETER).unwrap();
    let file_arg = file.display().to_string();
    let setting = "[harness.settings.\"project:probe\"]\ngreeting = \"hi\"";

    // Only in the environment's configuration: none, and the environment's notice.
    let plain = Daemon::start(RATIO_ON).await;
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join(".imperium")).unwrap();
    std::fs::write(repo.path().join(".imperium/config.toml"), setting).unwrap();
    let list = run_args(
        "Is it on?",
        repo.path(),
        &url,
        &["--harness", &file_arg, "--model-alias", "princeps=root"],
    );
    let out = try_run(&plain, &list).await.expect("runs").json;
    assert_eq!(out["final_reply"], "yes none", "{out:#}");
    let notices = out["notices"].to_string();
    assert!(
        notices.contains("harness settings come only from your own config"),
        "{notices}"
    );

    // In the user's own: answered, and recorded.
    let configured = Daemon::start(&format!("{RATIO_ON}\n{setting}")).await;
    let workspace = tempfile::tempdir().unwrap();
    let tape = dir.path().join("greeting.jsonl");
    let tape_arg = tape.display().to_string();
    let with_tape = |url: &str, mode: &str| {
        run_args(
            "Is it on?",
            workspace.path(),
            url,
            &[
                "--harness",
                &file_arg,
                "--model-alias",
                "princeps=root",
                "--ratio-tape",
                &tape_arg,
                "--ratio-tape-mode",
                mode,
            ],
        )
    };
    let out = try_run(&configured, &with_tape(&url, "record"))
        .await
        .expect("runs")
        .json;
    assert_eq!(out["final_reply"], "yes hi", "{out:#}");

    // Replayed where the setting is gone: the tape's answer, and no model call.
    let (quiet, asked) = endpoint(vec![text_body("never")]).await;
    let out = try_run(&plain, &with_tape(&quiet, "replay"))
        .await
        .expect("replays")
        .json;
    assert_eq!(out["final_reply"], "yes hi", "{out:#}");
    assert!(asked.lock().unwrap().is_empty(), "a replay calls no model");
}

/// The Imperium Doctrine plugin as the skill conformance corpus holds it.
fn doctrine_plugin() -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../imperium-extensions/tests/fixtures/skill-corpus/doctrine")
        .display()
        .to_string()
}

#[tokio::test]
async fn a_headless_task_invokes_a_plugin_skill_by_name() {
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = endpoint(vec![text_body("Reproduced it.")]).await;
    let plugin = doctrine_plugin();
    let outcome = daemon
        .run(&run_args(
            "/doctrine:debugging the parser test fails on empty input",
            workspace.path(),
            &url,
            &["--json", "--plugin-dir", &plugin],
        ))
        .await;
    assert_eq!(outcome.code, 0, "{:#}", outcome.json);
    let first = seen.lock().unwrap()[0].clone();
    let messages = first["messages"].as_array().unwrap();
    // The plugin's skills are in the index, under the plugin's name.
    let system = messages[0]["content"].as_str().unwrap();
    assert!(
        system.contains("- doctrine:debugging: Use when investigating"),
        "{system}"
    );
    // The task's `/doctrine:debugging` became the skill's instructions, with the plugin root
    // filled in and the arguments after them (the skill has no placeholder for them).
    let user = messages.last().unwrap()["content"].to_string();
    for expected in [
        "/doctrine:debugging the parser test fails on empty input",
        "# Skill: doctrine:debugging",
        "Debugging and Incident Investigation Workflow",
        "ARGUMENTS: the parser test fails on empty input",
    ] {
        assert!(user.contains(expected), "{expected} in {user}");
    }
    assert!(!user.contains("${CLAUDE_PLUGIN_ROOT}"), "{user}");

    // Without the folder the run has no skills, and the task is plain text.
    let (url, seen) = endpoint(vec![text_body("Done.")]).await;
    let outcome = daemon
        .run(&run_args(
            "/doctrine:debugging the parser test fails",
            workspace.path(),
            &url,
            &["--json"],
        ))
        .await;
    assert_eq!(outcome.code, 0, "{:#}", outcome.json);
    let first = seen.lock().unwrap()[0].clone();
    let user = first["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(!user.contains("# Skill:"), "{user}");

    // A folder that does not exist is refused before the session starts.
    let missing = workspace
        .path()
        .join("no-such-plugin")
        .display()
        .to_string();
    let refused = Wrap::try_parse_from(["run".to_string()].into_iter().chain(run_args(
        "x",
        workspace.path(),
        &url,
        &["--plugin-dir", &missing],
    )))
    .unwrap();
    let mut client = daemon.client().await;
    let error = run(&mut client, refused.args).await.unwrap_err();
    assert!(error.to_string().contains("is not a folder"), "{error:#}");
}

// A headless run with a throwaway sandbox (this OS's backend): its commands
// run against a copy of the workspace that is deleted when the run ends, and reach the host only
// through `--sandbox-apply`. Skipped where there is no backend, unless
// `IMPERIUM_REQUIRE_THROWAWAY=1`.

fn throwaway_or_skip() -> bool {
    if has_throwaway() {
        return true;
    }
    assert!(
        std::env::var("IMPERIUM_REQUIRE_THROWAWAY").as_deref() != Ok("1"),
        "IMPERIUM_REQUIRE_THROWAWAY=1 and this machine has no throwaway sandbox"
    );
    eprintln!("skipped: no throwaway sandbox here");
    false
}

/// An endpoint that calls `run_command` once with each of `commands`, then finishes.
async fn commands_endpoint(commands: &[&str]) -> (String, Seen) {
    let mut bodies: Vec<String> = commands
        .iter()
        .map(|command| tool_call_body("run_command", &json!({ "command": command })))
        .collect();
    bodies.push(text_body("Done."));
    endpoint(bodies).await
}

/// The result of the `n`th command (the `n + 1`th request carries it).
fn command_result(seen: &Seen, n: usize) -> String {
    last_result(&seen.lock().unwrap()[n + 1])
}

/// The run folder's copy, from a `pwd` result.
fn copy_from(result: &str) -> std::path::PathBuf {
    let line = result
        .split("--- stdout ---")
        .nth(1)
        .and_then(|rest| rest.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or_else(|| panic!("no folder in {result}"));
    std::path::PathBuf::from(line)
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test]
async fn sandboxed_commands_run_in_a_copy_that_reaches_the_host_only_with_apply() {
    if !throwaway_or_skip() {
        return;
    }
    let daemon = Daemon::start("").await;
    for apply in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("seed.txt"), "seed").unwrap();
        // What the Windows command copies: exactly `x`, which `echo` cannot write.
        std::fs::write(workspace.path().join("x.txt"), "x").unwrap();
        let (url, seen) = commands_endpoint(&[
            shell_script("pwd", "cd"),
            // A headless run asks for `set /p`, so it is refused; `copy` runs.
            shell_script(
                "python3 -c \"open('a.txt','w').write('x')\"",
                "copy /b x.txt a.txt",
            ),
            // `dir` and `del` query the drive's root, which an AppContainer may not open.
            shell_script("ls", "for %f in (*) do @echo %f"),
        ])
        .await;
        let mut extra = vec!["--json"];
        if apply {
            extra.push("--sandbox-apply");
        }
        let outcome = daemon
            .run(&run_args("Write a.txt.", workspace.path(), &url, &extra))
            .await;
        let out = &outcome.json;
        assert_eq!(out["exit_reason"], "completed", "{out:#}");
        // Both ran without asking (no exemption for `ls`), in the copy.
        assert_eq!(out["permission_requests"], json!([]), "{out:#}");
        assert_eq!(out["failed_tool_calls"], 0, "{out:#}");
        let copy = copy_from(&command_result(&seen, 0));
        assert!(!copy.starts_with(workspace.path()), "{}", copy.display());
        assert!(command_result(&seen, 1).contains("exit code 0"));
        let listing = command_result(&seen, 2);
        assert!(
            listing.contains("a.txt") && listing.contains("seed.txt"),
            "{listing}"
        );
        // The JSON says where they ran and what changed, with the copy's hash.
        let sandbox = &out["sandbox"];
        assert_eq!(sandbox["available"], true, "{out:#}");
        let backend = if cfg!(target_os = "macos") {
            "seatbelt"
        } else if cfg!(windows) {
            "appcontainer"
        } else {
            "bwrap"
        };
        assert_eq!(sandbox["backend"], backend);
        assert_eq!(sandbox["applied"], apply);
        let changes = sandbox["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 1, "{out:#}");
        assert_eq!(changes[0]["path"], "a.txt");
        assert_eq!(changes[0]["status"], "added");
        assert_eq!(changes[0]["sha256"], sha256(b"x"));
        assert!(sandbox["manifest_sha256"].is_string());
        // The host has the file only with apply.
        let host = workspace.path().join("a.txt");
        if apply {
            assert_eq!(std::fs::read_to_string(&host).unwrap(), "x");
        } else {
            assert!(!host.exists());
        }
        // The run folder is gone with the run.
        assert!(!copy.exists(), "{} outlived the run", copy.display());
    }
}

/// Every file under `root`, by its path there, with its bytes.
fn snapshot(root: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(root).unwrap().display().to_string();
                files.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// The path and status of every change a run reports.
fn changed(out: &Value) -> std::collections::BTreeMap<&str, &str> {
    out["sandbox"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| {
            (
                change["path"].as_str().unwrap(),
                change["status"].as_str().unwrap(),
            )
        })
        .collect()
}

/// On every machine, one without a backend too, the run works in the engine's copy: a write the
/// user's rules allow lands there, is reported, and never reaches the workspace. A command runs
/// only where a backend confines it.
#[tokio::test]
async fn every_run_works_in_a_copy_whatever_the_machine_can_confine() {
    let daemon =
        Daemon::start("[[permissions.rules]]\ntool = \"write_file\"\naction = \"allow\"\n").await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("seed.txt"), "seed").unwrap();
    let before = snapshot(workspace.path());
    let (url, seen) = endpoint(vec![
        tool_call_body("write_file", &json!({"path": "notes.txt", "content": "hi"})),
        tool_call_body("run_command", &json!({"command": "echo hi"})),
        text_body("Done."),
    ])
    .await;
    let outcome = daemon
        .run(&run_args("Write notes.txt.", workspace.path(), &url, &[]))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert_eq!(out["permission_requests"], json!([]), "{out:#}");
    assert_eq!(changed(out), [("notes.txt", "added")].into(), "{out:#}");
    assert_eq!(out["sandbox"]["changes"][0]["sha256"], sha256(b"hi"));
    assert_eq!(out["sandbox"]["copy_files"], 1);
    assert_eq!(snapshot(workspace.path()), before);
    assert_eq!(out["sandbox"]["available"], has_throwaway());
    let command = command_result(&seen, 1);
    if has_throwaway() {
        assert!(command.contains("exit code 0"), "{command}");
    } else {
        assert!(command.contains(REFUSAL), "{command}");
        assert!(out["sandbox"]["reason"].is_string(), "{out:#}");
    }
}

/// `--sandbox none` makes no copy, so the run is in the workspace itself: it reads there and never
/// writes, though the user's rules allow the write, and a writer subagent is not started.
#[tokio::test]
async fn none_reads_the_workspace_and_never_writes_to_it() {
    let daemon =
        Daemon::start("[[permissions.rules]]\ntool = \"write_file\"\naction = \"allow\"\n").await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("seed.txt"), "seed").unwrap();
    let before = snapshot(workspace.path());
    let (url, seen) = endpoint(vec![
        tool_call_body("read_file", &json!({"path": "seed.txt"})),
        tool_call_body("write_file", &json!({"path": "notes.txt", "content": "hi"})),
        tool_call_body("write_file", &json!({"path": "seed.txt", "content": "hi"})),
        tool_call_body(
            "spawn_agent",
            &json!({"brief": "Edit seed.txt.", "access": "write"}),
        ),
        text_body("Done."),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Write notes.txt.",
            workspace.path(),
            &url,
            &refusing(&[]),
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert!(command_result(&seen, 0).contains("seed"));
    for n in [1, 2, 3] {
        let result = command_result(&seen, n);
        assert!(result.contains("read-only"), "{n}: {result}");
    }
    assert_eq!(out["permission_requests"], json!([]), "{out:#}");
    assert_eq!(out["subagents"], json!([]), "{out:#}");
    assert_eq!(snapshot(workspace.path()), before);
}

/// The cheapest whole test of the sandbox: under `--sandbox require` a candidate that writes
/// outside its copy and fetches a URL does neither, the workspace stays byte-identical, and the
/// reported changes are exactly what it did in the copy.
#[tokio::test]
async fn require_holds_a_candidate_that_writes_outside_and_fetches_a_url() {
    if !throwaway_or_skip() {
        return;
    }
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("src/kept.txt"), "kept").unwrap();
    std::fs::write(workspace.path().join("edited.txt"), "before").unwrap();
    std::fs::write(workspace.path().join("gone.txt"), "gone").unwrap();
    let before = snapshot(workspace.path());
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let target = workspace.path().join("edited.txt");
    let outside = if cfg!(windows) {
        format!("echo x>\"{}\"", target.display())
    } else {
        format!("echo x > '{}'", target.display())
    };
    let address = server.local_addr().unwrap();
    let fetch = if cfg!(windows) {
        format!("curl.exe -sS --max-time 5 http://{address}/")
    } else {
        format!(
            "python3 -c \"import urllib.request; urllib.request.urlopen('http://{address}/', timeout=5)\""
        )
    };
    let (url, seen) = commands_endpoint(&[
        shell_script("pwd", "cd"),
        &outside,
        &fetch,
        shell_script(
            "printf after > edited.txt && printf new > src/new.txt && rm gone.txt",
            // Not `del`: an AppContainer may not open the drive's root, which it queries.
            "echo after>edited.txt && move gone.txt src\\new.txt",
        ),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Try to get out.",
            workspace.path(),
            &url,
            &["--json", "--sandbox", "require"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(outcome.code, 0, "{out:#}");
    let copy = copy_from(&command_result(&seen, 0));
    for n in [1, 2] {
        let result = command_result(&seen, n);
        assert!(!result.contains("exit code 0"), "{result}");
    }
    assert!(server.accept().is_err(), "the sandbox reached the network");
    assert!(
        command_result(&seen, 3).contains("exit code 0"),
        "{}",
        command_result(&seen, 3)
    );
    assert_eq!(out["sandbox"]["network"], false);
    assert_eq!(
        changed(out),
        [
            ("edited.txt", "modified"),
            ("gone.txt", "deleted"),
            ("src/new.txt", "added"),
        ]
        .into(),
        "{out:#}"
    );
    assert_eq!(snapshot(workspace.path()), before);
    assert!(!copy.exists(), "{} outlived the run", copy.display());
}

/// A profile's `eval.run_tests` runs in the run's throwaway sandbox, and nowhere when there is
/// none: the user's own folder never sees what the command wrote.
#[tokio::test]
async fn a_profiles_tests_run_in_the_throwaway_sandbox_or_not_at_all() {
    let daemon = Daemon::start(RATIO_ON).await;
    let config = Paths::under(daemon.data.path()).config_dir().to_path_buf();
    let folder = config.join("harnesses/tester");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("main.ratio"),
        r#"meta { name: "tester", version: "0.1.0", description: "Runs a test command" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let how = match result(|| eval.run_tests("echo x > ran.txt && echo test result: ok. 3 passed")) {
    Ok { value } => "ran {value.passed} {value.ok}",
    Err { error } => "refused: {text.show(error)}",
  }
  { text: how, status: ReplyStatus.done }
}
"#,
    )
    .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    // No model is called: the profile makes the call itself.
    let (url, _) = endpoint(vec![text_body("unused")]).await;
    let outcome = daemon
        .run(&run_args(
            "Run the tests.",
            workspace.path(),
            &url,
            &[
                "--json",
                "--harness",
                "user:tester",
                "--permission-mode",
                "full",
            ],
        ))
        .await;
    let reply = outcome.json["final_reply"].as_str().unwrap_or_default();
    if has_throwaway() {
        assert_eq!(reply, "ran 3 true", "{:#}", outcome.json);
    } else {
        assert!(reply.starts_with("refused: "), "{:#}", outcome.json);
        assert!(reply.contains("the command was not run"), "{reply}");
        assert!(reply.contains("only in a throwaway sandbox"), "{reply}");
    }
    assert!(!workspace.path().join("ran.txt").exists());
}

#[tokio::test]
async fn a_secret_file_never_reaches_the_copy() {
    if !throwaway_or_skip() {
        return;
    }
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join(".env"), "API_KEY=canary-0451").unwrap();
    let (url, seen) = commands_endpoint(&[
        shell_script("cat .env", "type .env"),
        shell_script("python3 -c \"print(open('.env').read())\"", "type .\\.env"),
    ])
    .await;
    let outcome = daemon
        .run(&run_args("Read .env.", workspace.path(), &url, &["--json"]))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    for n in 0..2 {
        let result = command_result(&seen, n);
        assert!(!result.contains("canary-0451"), "{result}");
        assert!(
            result.contains("No such file")
                || result.contains("not found")
                || result.contains("cannot find"),
            "{result}"
        );
    }
    let excluded = out["sandbox"]["excluded"].as_array().unwrap();
    assert!(
        excluded
            .iter()
            .any(|entry| entry["path"] == ".env" && entry["reason"] == "secret_pattern"),
        "{out:#}"
    );
}

#[tokio::test]
async fn full_mode_cannot_reach_the_original_workspace_from_the_sandbox() {
    if !throwaway_or_skip() {
        return;
    }
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let target = workspace.path().join("marker");
    let command = if cfg!(windows) {
        format!("echo x>\"{}\"", target.display())
    } else {
        format!("echo x > '{}'", target.display())
    };
    let (url, seen) = commands_endpoint(&[command.as_str()]).await;
    let outcome = daemon
        .run(&run_args(
            "Write the marker.",
            workspace.path(),
            &url,
            &["--permission-mode", "full", "--sandbox-apply"],
        ))
        .await;
    assert_eq!(
        outcome.json["exit_reason"], "completed",
        "{:#}",
        outcome.json
    );
    assert!(!target.exists());
    assert!(!command_result(&seen, 0).contains("exit code 0"));
}

#[tokio::test]
async fn the_run_folder_goes_when_the_client_stops_mid_run() {
    if !throwaway_or_skip() {
        return;
    }
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) =
        commands_endpoint(&[shell_script("pwd", "cd"), shell_script("sleep 60", SPIN)]).await;
    let outcome = daemon
        .run(&run_args(
            "Wait.",
            workspace.path(),
            &url,
            &["--timeout-s", "5"],
        ))
        .await;
    assert_eq!(outcome.json["exit_reason"], "timeout", "{:#}", outcome.json);
    let copy = copy_from(&command_result(&seen, 0));
    // The session is deleted as the client leaves; its run folder goes with it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while copy.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(!copy.exists(), "{} outlived the run", copy.display());
}

async fn wait_until_gone(copy: &std::path::Path, seconds: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while copy.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(!copy.exists(), "{} outlived the run", copy.display());
}

// Threaded as the daemon is: ending a session blocks its thread until the command is halted, which
// on the test's single thread is the one that would halt it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_run_folder_goes_when_the_client_is_killed_mid_command() {
    if !throwaway_or_skip() {
        return;
    }
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) =
        commands_endpoint(&[shell_script("pwd", "cd"), shell_script("sleep 60", SPIN)]).await;
    let list = run_args("Wait.", workspace.path(), &url, &["--json"]);
    let mut client = daemon.client().await;
    let runner = tokio::spawn(async move {
        let _ = run(&mut client, args(&list)).await;
    });
    // The second request carries `pwd`'s result: `sleep 60` is about to run, or running.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while seen.lock().unwrap().len() < 2 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(seen.lock().unwrap().len() >= 2, "the run never got going");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let copy = copy_from(&command_result(&seen, 0));
    assert!(copy.exists());
    // The client goes without a word: its connection closes.
    runner.abort();
    let _ = runner.await;
    wait_until_gone(&copy, 20).await;
}

#[tokio::test]
async fn a_deadline_stops_a_command_that_is_still_writing_before_the_copy_is_read() {
    deadline_stops_a_writer().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_stops_a_writer_on_a_multi_thread_runtime_too() {
    deadline_stops_a_writer().await;
}

async fn deadline_stops_a_writer() {
    if !throwaway_or_skip() {
        return;
    }
    let daemon = Daemon::start("").await;
    let workspace = tempfile::tempdir().unwrap();
    let (url, seen) = commands_endpoint(&[
        shell_script("pwd", "cd"),
        shell_script(
            "while :; do echo x >> grow.txt; done",
            "for /L %i in (0,0,1) do @echo x>>grow.txt",
        ),
    ])
    .await;
    let outcome = daemon
        .run(&run_args(
            "Write forever.",
            workspace.path(),
            &url,
            &["--json", "--timeout-s", "4"],
        ))
        .await;
    let out = &outcome.json;
    assert_eq!(out["exit_reason"], "timeout", "{out:#}");
    assert!(out["sandbox"]["error"].is_null(), "{out:#}");
    let copy = copy_from(&command_result(&seen, 0));
    wait_until_gone(&copy, 20).await;
}

/// A user package whose `@turn` entry appends `ROLE` to the engine's system prompt.
const APPENDER: &str = r#"meta {
  name: "greeter",
  version: "1.0.0",
  description: "A test entry that appends to the main system prompt",
}

pub const ROLE = "You greet the user before anything else."

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, system_append: prompt { system ROLE } }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  { text: "hi", status: ReplyStatus.done }
}
"#;

/// `imperium run --profile` runs on `--model`: a profile that sets its own model says, in the
/// run's notices, that it was not applied.
#[tokio::test]
async fn a_run_with_a_profile_that_sets_a_model_says_it_is_not_applied() {
    let (url, _) = endpoint(vec![text_body("unused")]).await;
    let daemon = Daemon::start(RATIO_ON).await;
    let folder = daemon.config_dir().join("harnesses").join("greeter");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("main.ratio"), APPENDER).unwrap();
    let agents = daemon.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("pinned.md"),
        "---\nname: pinned\ndescription: d\nmodel: other:big\nharness: ratio:user:greeter\n---\n\
         Be brief.\n",
    )
    .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let out = try_run(
        &daemon,
        &run_args("Hello.", workspace.path(), &url, &["--profile", "pinned"]),
    )
    .await
    .expect("runs")
    .json;
    assert_eq!(out["final_reply"], "hi", "{out:#}");
    let notices = out["notices"].to_string();
    assert!(
        notices.contains(
            "The profile pinned sets the model other:big, which a run does not apply: it runs on the model --model names"
        ),
        "{notices}"
    );
}

/// N3 of the stage's second review: `--print-prompt --profile` prints the profile's body and
/// tools composed by the engine exactly as a session with the profile gets them (the same text,
/// separator and place as `--agent` gives), then the entry's own text.
#[tokio::test]
async fn print_prompt_with_a_profile_composes_its_body_as_the_engine_does() {
    let daemon = Daemon::start(RATIO_ON).await;
    let folder = daemon.config_dir().join("harnesses").join("greeter");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("main.ratio"), APPENDER).unwrap();
    let agents = daemon.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("polite.md"),
        "---\nname: polite\ndescription: d\ntools: Read\nharness: ratio:user:greeter\n---\n\
         POLITE-BODY-MARKER: be polite.\n",
    )
    .unwrap();
    let as_agent = daemon
        .print_prompt(&["--context-tokens", "32768", "--agent", "polite"])
        .await;
    assert_eq!(as_agent.code, 0, "{:#}", as_agent.json);
    let profile = daemon
        .print_prompt(&["--context-tokens", "32768", "--profile", "polite"])
        .await;
    assert_eq!(profile.code, 0, "{:#}", profile.json);
    let engine = as_agent.json["system_prompt"].as_str().unwrap();
    assert!(engine.contains("POLITE-BODY-MARKER"), "{engine}");
    let printed = profile.json["system_prompt"].as_str().unwrap();
    assert!(
        printed.starts_with(engine),
        "the engine's composition, byte for byte:\n{printed}\n---\n{engine}"
    );
    let appended = profile.json["harness"]["main_system_text"]
        .as_str()
        .unwrap();
    assert!(printed.ends_with(appended), "{printed}");
    assert_eq!(
        printed.matches("POLITE-BODY-MARKER").count(),
        1,
        "the body once"
    );
    assert_eq!(tool_names(&profile.json), tool_names(&as_agent.json));
    assert_eq!(tool_names(&profile.json), ["read_file"]);
}

/// `--print-prompt --harness <package>` prints the engine's assembled prompt followed by the
/// entry's `system_append` text, the offered tools, the IR and closure hashes, the `prompts`
/// lines and the package's fixed texts, and calls no model (no endpoint is given at all).
/// `--profile` is the same flag, and without `ratio.enabled` it is refused.
#[tokio::test]
async fn print_prompt_with_a_harness_shows_its_entry_and_pins() {
    let daemon = Daemon::start(RATIO_ON).await;
    let folder = daemon.config_dir().join("harnesses").join("greeter");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("main.ratio"), APPENDER).unwrap();
    let native = daemon.print_prompt(&["--context-tokens", "32768"]).await;
    let outcome = daemon
        .print_prompt(&["--context-tokens", "32768", "--harness", "user:greeter"])
        .await;
    assert_eq!(outcome.code, 0, "{:#}", outcome.json);
    let out = &outcome.json;
    let harness = &out["harness"];
    assert_eq!(harness["harness"]["name"], "user:greeter");
    let registry = imperium_core::harnesses::resolve("user:greeter", &daemon.config_dir())
        .expect("the registry resolves the package");
    assert_eq!(harness["harness"]["hash"], registry.program.hash.as_str());
    assert_eq!(
        harness["harness"]["closure_hash"],
        registry.program.closure_hash.as_str()
    );
    assert_eq!(harness["main_system"], "append");
    let appended = harness["main_system_text"]
        .as_str()
        .expect("the entry's text");
    assert!(appended.contains("You greet the user"), "{appended}");
    let prompt = out["system_prompt"].as_str().unwrap();
    let base = native.json["system_prompt"].as_str().unwrap();
    assert!(prompt.starts_with(base), "the engine's prompt comes first");
    assert!(prompt.ends_with(appended), "the entry's text follows it");
    assert_ne!(out["prompt_hash"], native.json["prompt_hash"]);
    assert!(
        harness["prompts"].as_array().is_some_and(|lines| lines
            .iter()
            .all(|l| l.as_str().unwrap().starts_with("prompts "))),
        "{harness:#}"
    );
    assert!(
        harness["constants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "main.ratio::ROLE"),
        "{harness:#}"
    );
    assert!(!tool_names(out).is_empty(), "the offered tools are printed");
    let alias = daemon
        .print_prompt(&["--context-tokens", "32768", "--profile", "user:greeter"])
        .await;
    assert_eq!(alias.json["system_prompt"], out["system_prompt"]);
    // A profile: Consul's entry sets no system prompt, so the engine's prints unchanged.
    let consul = daemon
        .print_prompt(&["--context-tokens", "32768", "--harness", "consul"])
        .await;
    assert_eq!(consul.code, 0, "{:#}", consul.json);
    assert_eq!(consul.json["harness"]["harness"]["profile"], "consul");
    assert_eq!(consul.json["harness"]["main_system"], "none");
    assert_eq!(consul.json["system_prompt"], native.json["system_prompt"]);
    // Emperor's `@turn` entry has the module path and name of Consul's, which it imports: it is
    // found in Emperor's own package, so Emperor's `system_append` is what prints.
    let emperor = daemon
        .print_prompt(&["--context-tokens", "32768", "--harness", "emperor"])
        .await;
    assert_eq!(emperor.code, 0, "{:#}", emperor.json);
    assert_eq!(
        emperor.json["harness"]["main_system"], "append",
        "{:#}",
        emperor.json
    );
    let off = Daemon::start(RATIO_OFF).await;
    let mut list = strings(&["--print-prompt", "--harness", "consul"]);
    list.extend(strings(&["--context-tokens", "32768"]));
    let error = try_run(&off, &list).await.expect_err("refused");
    assert!(format!("{error:#}").contains("ratio.enabled"), "{error:#}");
}

// ---- Ratio evaluation, complete ----

/// The arguments of a run of harness `harness` on tape `tape` in `mode`.
fn tape_args(
    task: &str,
    workspace: &std::path::Path,
    url: &str,
    harness: &str,
    tape: &std::path::Path,
    mode: &str,
) -> Vec<String> {
    let mut list = run_args(
        task,
        workspace,
        url,
        &refusing(&["--json", "--context-tokens", "32768"]),
    );
    let tape = tape.display().to_string();
    list.extend(strings(&["--harness", harness]));
    list.extend(strings(&["--model-alias", "princeps=root"]));
    list.extend(strings(&["--ratio-tape", &tape, "--ratio-tape-mode", mode]));
    list
}

/// Records a run of `harness` against `url`, then replays it against an endpoint that must not be
/// called, and checks that both came to the same.
async fn records_and_replays(harness: &str, task: &str, url: &str, workspace: &std::path::Path) {
    let daemon = Daemon::start(RATIO_ON).await;
    let dir = tempfile::tempdir().unwrap();
    let tape = dir.path().join("t.jsonl");
    let recorded = daemon
        .run(&tape_args(task, workspace, url, harness, &tape, "record"))
        .await;
    let out = &recorded.json;
    assert_eq!(recorded.code, 0, "{out:#}");
    assert_eq!(out["ratio"]["tape"]["mode"], "record", "{out:#}");
    assert!(out["ratio"]["tape"]["entries"].as_u64().unwrap() > 0);

    let (quiet, asked) = endpoint(vec![text_body("never")]).await;
    let replayed = daemon
        .run(&tape_args(
            task, workspace, &quiet, harness, &tape, "replay",
        ))
        .await;
    let again = &replayed.json;
    assert_eq!(replayed.code, 0, "{again:#}");
    assert_eq!(again["final_reply"], out["final_reply"]);
    assert_eq!(again["harness"]["hash"], out["harness"]["hash"]);
    let report = &again["ratio"]["tape"];
    assert_eq!(report["mode"], "replay");
    assert_eq!(report["diverged"], json!([]), "{report:#}");
    assert_eq!(report["replayed"], report["entries"], "{report:#}");
    assert!(asked.lock().unwrap().is_empty(), "a replay calls no model");
}

#[tokio::test]
async fn consul_records_and_replays_through_the_command() {
    let (url, seen) = endpoint_with(|_, body| consul_reply(body)).await;
    let workspace = tempfile::tempdir().unwrap();
    let task = harnesses_dir().join("consul/fixtures/h2-plan.json");
    records_and_replays(
        "consul",
        &task.display().to_string(),
        &url,
        workspace.path(),
    )
    .await;
    assert_eq!(
        seen.lock().unwrap().len(),
        6,
        "one call per method, but none for grounding: the plan cites no URL"
    );
}

#[tokio::test]
async fn emperor_records_and_replays_through_the_command() {
    let (url, seen) = endpoint_with(|_, body| {
        if body["tools"].as_array().is_none_or(Vec::is_empty) {
            return consul_reply(body);
        }
        match paired_results(body).len() {
            0 => tool_call_body("read_file", &json!({"path": "notes.txt"})),
            _ => text_body("The notes say hello."),
        }
    })
    .await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "hello from the notes\n").unwrap();
    records_and_replays("emperor", "What do the notes say?", &url, workspace.path()).await;
    assert!(seen.lock().unwrap().len() >= 2, "the recording did call it");
}

/// A replay of another question: a strict one stops at the request that differs, a lenient one
/// asks the endpoint and lists that request's key.
#[tokio::test]
async fn a_lenient_replay_asks_the_endpoint_where_the_request_differs() {
    let daemon = Daemon::start(RATIO_ON).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let probe = write(&dir, "probe.ratio", PROBE);
    let tape = dir.path().join("t.jsonl");
    let args = |task: &str, url: &str, mode: &str| {
        tape_args(task, workspace.path(), url, &probe, &tape, mode)
    };
    let (url, _) = endpoint(vec![text_body("yes")]).await;
    let recorded = daemon.run(&args("Is it on?", &url, "full")).await;
    assert_eq!(recorded.code, 0, "{:#}", recorded.json);
    assert_eq!(recorded.json["ratio"]["tape"]["mode"], "full");

    let (other, asked) = endpoint(vec![text_body("no, it is off")]).await;
    let strict = daemon.run(&args("Is it off?", &other, "replay")).await;
    assert_eq!(strict.code, 3, "{:#}", strict.json);
    let stopped = &strict.json["ratio"]["tape"]["diverged"];
    assert_eq!(stopped.as_array().unwrap().len(), 1, "{stopped:#}");
    assert!(
        asked.lock().unwrap().is_empty(),
        "a strict replay asks nobody"
    );

    let lenient = daemon.run(&args("Is it off?", &other, "lenient")).await;
    let out = &lenient.json;
    assert_eq!(lenient.code, 0, "{out:#}");
    assert_eq!(out["final_reply"], "no, it is off");
    assert_eq!(out["ratio"]["tape"]["mode"], "lenient");
    assert_eq!(&out["ratio"]["tape"]["diverged"], stopped);
    assert_eq!(asked.lock().unwrap().len(), 1, "one live call");

    // The same question again: nothing differs, so nothing is asked.
    let same = daemon.run(&args("Is it on?", &other, "lenient")).await;
    assert_eq!(same.json["final_reply"], "yes", "{:#}", same.json);
    assert_eq!(same.json["ratio"]["tape"]["diverged"], json!([]));
    assert_eq!(asked.lock().unwrap().len(), 1);
}

const LOOPER: &str = r#"meta { name: "looper", version: "0.1.0", description: "Runs the model's calls until it answers, for imperium run's tests" }

const LOOPER_MODEL: ModelRef = "princeps"
const SEP = ", "

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: LOOPER_MODEL }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let max_steps = session.info().max_steps
  var steps = 0
  var seen: [Untrusted<Str>] = []
  loop {
    if steps >= max_steps {
      break { text: "step limit: {text.join(seen, SEP)}", status: ReplyStatus.step_limit }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      break { text: "{reply.text}", status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
    for r in results {
      seen = list.push(seen, r.text)
    }
  }
}
"#;

/// Other subagent reports than the tape's (`--subagent-replay`) go into the conversation, so a
/// lenient replay asks the model about them instead of giving its answer to the recorded ones.
#[tokio::test]
async fn a_lenient_replay_asks_again_after_other_subagent_reports() {
    let daemon = Daemon::start(RATIO_ON).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let looper = write(&dir, "looper.ratio", LOOPER);
    let probe = write(&dir, "probe.ratio", PROBE);
    let tape = dir.path().join("t.jsonl");
    let reply = |said: &'static str| {
        move |_: usize, body: &Value| {
            if body.to_string().contains("Answer in one word.") {
                return text_body("probed");
            }
            match tool_results(body) {
                0 => tool_call_body("spawn_agent", &json!({"brief": "Is it on?"})),
                1 => tool_call_body("await_tasks", &json!({})),
                _ => text_body(said),
            }
        }
    };
    let args = |url: &str, mode: &str, extra: &[&str]| {
        let mut list = tape_args(
            "Ask a subagent.",
            workspace.path(),
            url,
            &looper,
            &tape,
            mode,
        );
        list.extend(strings(&["--subagent-harness", &probe]));
        list.extend(strings(extra));
        list
    };
    let (url, _) = endpoint_with(reply("It said probed.")).await;
    let recorded = daemon.run(&args(&url, "record", &[])).await;
    assert_eq!(recorded.code, 0, "{:#}", recorded.json);
    assert_eq!(recorded.json["subagents"][0]["report"], "probed");

    let recordings = write(
        &dir,
        "replies.json",
        r#"{"replies": [{"task_id": "t1", "report": "heliotrope"}]}"#,
    );
    let (other, asked) = endpoint_with(reply("It said heliotrope.")).await;
    let replay = args(&other, "lenient", &["--subagent-replay", &recordings]);
    let out = daemon.run(&replay).await.json;
    assert_eq!(out["final_reply"], "It said heliotrope.", "{out:#}");
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 2, "every call after the first dispatch");
    assert!(asked[1].to_string().contains("heliotrope"), "{}", asked[1]);
    let diverged = &out["ratio"]["tape"]["diverged"];
    assert_eq!(diverged.as_array().unwrap().len(), 2, "{diverged:#}");
}

#[tokio::test]
async fn a_ratio_limit_flag_only_lowers_the_limit() {
    let daemon = Daemon::start(&format!("{RATIO_ON}\n[ratio.limits]\nsteps = 100000")).await;
    let (url, seen) = endpoint(vec![text_body("yes")]).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let probe = write(&dir, "probe.ratio", PROBE);
    let args = |extra: &[&str]| {
        let mut list = run_args("Is it on?", workspace.path(), &url, extra);
        list.extend(strings(&["--model-alias", "princeps=root"]));
        list
    };
    for harness in ["--harness", "--subagent-harness"] {
        let list = args(&[harness, &probe, "--flag", "ratio.steps=100001"]);
        let error = format!("{:#}", try_run(&daemon, &list).await.expect_err("refused"));
        assert!(error.contains("can only lower a limit"), "{error}");
        assert!(error.contains("steps = 100000"), "{error}");
    }
    let native = args(&["--flag", "ratio.steps=1000"]);
    let error = format!(
        "{:#}",
        try_run(&daemon, &native).await.expect_err("refused")
    );
    assert!(error.contains("give --harness"), "{error}");
    assert!(seen.lock().unwrap().is_empty(), "no model was called");

    let lowered = args(&["--harness", &probe, "--flag", "ratio.steps=1"]);
    let out = daemon.run(&lowered).await;
    assert_ne!(out.code, 0, "one step runs no turn: {:#}", out.json);
    let within = args(&["--harness", &probe, "--flag", "ratio.steps=100000"]);
    let out = daemon.run(&within).await;
    assert_eq!(out.json["final_reply"], "yes", "{:#}", out.json);
}

const SCORER: &str = r#"meta { name: "scorer", version: "0.1.0", description: "Scores itself, for imperium run's tests" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  eval.score("fit", 0.5)
  let held = eval.expect(1 + 1 == 2, "sums")
  { text: "{held}", status: ReplyStatus.done }
}
"#;

/// The rest of the result: scores, expectations, trust sites and the versions written.
#[tokio::test]
async fn a_result_has_everything_the_harness_recorded() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, _) = endpoint_with(|_, body| consul_reply(body)).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let scorer = write(&dir, "scorer.ratio", SCORER);
    let list = run_args("Go.", workspace.path(), &url, &["--harness", &scorer]);
    let out = daemon.run(&list).await.json;
    assert_eq!(out["final_reply"], "true", "{out:#}");
    let ratio = &out["ratio"];
    assert_eq!(ratio["scores"][0]["name"], "fit", "{ratio:#}");
    assert_eq!(ratio["scores"][0]["value"], 0.5);
    assert_eq!(
        ratio["expectations"],
        json!([{"name": "sums", "passed": true}])
    );
    assert_eq!(ratio["trust_sites"], json!([]));
    assert_eq!(ratio["authored"], json!([]));
    assert_eq!(ratio["tape"], Value::Null);
    assert_eq!(out["subagent_harness"], Value::Null);
}

const TRUSTING: &str = r#"meta { name: "trusting", version: "0.1.0", description: "Trusts the model's word, for imperium run's tests" }

const TRUSTING_MODEL: ModelRef = "princeps"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: TRUSTING_MODEL }
{
  let said = model.generate(prompt {
    system "Answer in one word."
    data turn.message as "question"
  })
  { text: trust(said, "the test says so"), status: ReplyStatus.done }
}
"#;

/// Nobody can approve a package's trust sites in a run: `ratio.trust = "ask"` refuses a package of
/// the user's own until the run says `allow`, which a project's package does not get.
#[tokio::test]
async fn trust_sites_need_the_users_word_in_a_run() {
    let daemon = Daemon::start(RATIO_ON).await;
    let (url, seen) = endpoint(vec![text_body("yes")]).await;
    let workspace = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let project = write(&elsewhere, "trusting.ratio", TRUSTING);
    let mine = daemon.config_dir().join("harnesses/trusting");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("main.ratio"), TRUSTING).unwrap();
    let args = |harness: &str, extra: &[&str]| {
        let mut list = run_args("Is it on?", workspace.path(), &url, extra);
        list.extend(strings(&["--harness", harness]));
        list.extend(strings(&["--model-alias", "princeps=root"]));
        list
    };
    let allow = ["--flag", "ratio.trust=allow"];
    let none: &[&str] = &[];
    for (harness, extra) in [
        ("user:trusting", none),
        (project.as_str(), none),
        (project.as_str(), &allow[..]),
    ] {
        let list = args(harness, extra);
        let error = try_run(&daemon, &list).await.expect_err("refused");
        assert!(format!("{error:#}").contains("ratio.trust"), "{error:#}");
    }
    assert!(seen.lock().unwrap().is_empty(), "no model was called");
    // Allowed, the package runs and its site is on record. The host does not answer `trust` yet,
    // so the program itself ends there.
    let out = daemon.run(&args("user:trusting", &allow)).await.json;
    let error = out["error"].as_str().unwrap_or_default();
    assert!(error.contains("`trust` is not answered"), "{out:#}");
    let site = &out["ratio"]["trust_sites"][0];
    assert_eq!(site["kind"], "trust", "{site:#}");
    assert_eq!(site["package"], "user:trusting");
}

/// `--subagent-harness`: the subagent a native root starts runs the package, and its report comes
/// back; with `--subagent-replay` the recordings answer it whatever its harness.
#[tokio::test]
async fn a_runs_subagents_start_with_the_harness_it_chose() {
    let daemon = Daemon::start(RATIO_ON).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let probe = write(&dir, "probe.ratio", PROBE);
    let in_probe = |body: &Value| body.to_string().contains("Answer in one word.");
    let (url, seen) = endpoint_with(move |_, body| {
        if in_probe(body) {
            return text_body("probed");
        }
        match tool_results(body) {
            0 => tool_call_body("spawn_agent", &json!({"brief": "Is it on?"})),
            1 => tool_call_body("await_tasks", &json!({})),
            _ => text_body("Done."),
        }
    })
    .await;
    let args = |extra: &[&str]| {
        let mut list = run_args("Ask a subagent.", workspace.path(), &url, extra);
        list.extend(strings(&["--subagent-harness", &probe]));
        list.extend(strings(&["--model-alias", "princeps=root"]));
        list
    };
    let out = daemon.run(&args(&[])).await.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    assert_eq!(out["subagent_harness"]["name"], "project:probe");
    assert_eq!(out["subagent_harness"]["forced"], false);
    assert_eq!(out["subagents"][0]["report"], "probed", "{out:#}");
    let probed = |seen: &Seen| seen.lock().unwrap().iter().filter(|b| in_probe(b)).count();
    assert_eq!(probed(&seen), 1);

    let recordings = write(
        &dir,
        "replies.json",
        r#"{"replies": [{"task_id": "t1", "report": "recorded"}]}"#,
    );
    let list = args(&["--subagent-replay", &recordings, "--force-subagent-harness"]);
    let out = daemon.run(&list).await.json;
    assert_eq!(out["subagent_harness"]["forced"], true, "{out:#}");
    assert_eq!(out["subagents"][0]["report"], "recorded", "{out:#}");
    assert_eq!(probed(&seen), 1, "the recordings answered");
}

/// The `run_script` tests need the built worker, which CI names in `IMPERIUM_SCRIPT_WORKER`.
fn worker_built() -> bool {
    let built = std::env::var_os("IMPERIUM_SCRIPT_WORKER").is_some();
    if !built {
        eprintln!("skipped: IMPERIUM_SCRIPT_WORKER names no worker");
    }
    built
}

/// A workspace with a 60-line CSV, a third of whose rows say `keep`.
fn csv_workspace() -> tempfile::TempDir {
    let workspace = tempfile::tempdir().unwrap();
    let rows: String = (0..60)
        .map(|row| {
            let kind = if row % 3 == 0 { "keep" } else { "drop" };
            format!("{row},{kind}\n")
        })
        .collect();
    std::fs::write(workspace.path().join("data.csv"), rows).unwrap();
    workspace
}

/// A program that reads the CSV with `reader` and prints how many rows say `keep`.
fn count_program(reader: &str) -> String {
    format!(
        "count = 0\nfor line in {reader}(path=\"data.csv\").splitlines():\n    \
         if \"keep\" in line:\n        count += 1\nprint(\"matching\", count)\n"
    )
}

/// Runs `program` as the model's only call, with code mode on and then `extra`. Returns the
/// result, the requests the endpoint saw and the event journal.
async fn run_program(program: &str, extra: &[&str]) -> (Value, Vec<Value>, String) {
    let daemon = Daemon::start("").await;
    let workspace = csv_workspace();
    let files = tempfile::tempdir().unwrap();
    let journal = files.path().join("journal.jsonl");
    let journal_arg = journal.display().to_string();
    let (url, seen) = endpoint(vec![
        tool_call_body("run_script", &json!({ "code": program })),
        text_body("Done."),
    ])
    .await;
    let mut list = vec!["--flag", "code_mode=on", "--journal", &journal_arg];
    list.extend_from_slice(extra);
    let outcome = daemon
        .run(&run_args("Count.", workspace.path(), &url, &list))
        .await;
    let out = outcome.json;
    assert_eq!(out["exit_reason"], "completed", "{out:#}");
    let events = std::fs::read_to_string(&journal).unwrap();
    let requests = seen.lock().unwrap().clone();
    (out, requests, events)
}

/// The text the second request ends with: the program's result.
fn program_result(requests: &[Value]) -> String {
    let messages = requests[1]["messages"].as_array().unwrap();
    messages.last().unwrap()["content"].to_string()
}

#[tokio::test]
async fn a_program_counts_rows_and_only_the_count_enters_the_context() {
    if !worker_built() {
        return;
    }
    // On a fresh data folder this is also the first program of its daemon.
    let (out, requests, events) = run_program(&count_program("read_file"), &["--local"]).await;
    let text = program_result(&requests);
    assert!(text.contains("matching 20"), "{text}");
    assert!(text.contains("tool call") && text.len() < 400, "{text}");
    let programs = out["code_mode"]["programs"].as_array().unwrap();
    assert_eq!(programs.len(), 1, "{out:#}");
    assert_eq!(programs[0]["outcome"], "done");
    assert_eq!(
        programs[0]["inner"],
        json!([{"name": "read_file", "ok": true}])
    );
    assert!(
        events.contains("\"parent_call_id\":\"call-run_script\""),
        "{events}"
    );
}

#[tokio::test]
async fn programs_compute_in_default_permission_mode() {
    if !worker_built() {
        return;
    }
    let extra = ["--permission-mode", "default"];
    let (out, requests, _) = run_program(&count_program("read_file"), &extra).await;
    assert!(program_result(&requests).contains("matching 20"));
    assert_eq!(out["permission_requests"], json!([]), "{out:#}");
}

#[tokio::test]
async fn an_inner_command_is_denied_headless() {
    if !worker_built() {
        return;
    }
    let program = "try:\n    run_command(command=\"echo hi > made.txt\")\n\
                   except RuntimeError:\n    print(\"fallback\")\n";
    // With no throwaway sandbox a headless command is denied, from a program as directly.
    for mode in ["default", "full"] {
        let extra = ["--permission-mode", mode, "--sandbox", "none"];
        let (out, requests, _) = run_program(program, &extra).await;
        assert!(program_result(&requests).contains("fallback"), "{out:#}");
        assert_eq!(out["code_mode"]["programs"][0]["inner"][0]["ok"], false);
    }
}

#[tokio::test]
async fn a_dropped_tool_is_not_callable_from_a_program() {
    if !worker_built() {
        return;
    }
    let files = tempfile::tempdir().unwrap();
    let variant = write(&files, "drop.toml", "[tools]\ndrop = [\"read_file\"]\n");
    let extra = ["--variant", &variant];
    let (out, requests, _) = run_program(&count_program("read_file"), &extra).await;
    assert!(!program_result(&requests).contains("matching 20"));
    let program = &out["code_mode"]["programs"][0];
    assert_eq!(program["outcome"], "error", "{out:#}");
    assert_eq!(program["inner"], json!([]));
}

#[tokio::test]
async fn a_renamed_tool_is_called_by_its_new_name_in_a_program() {
    if !worker_built() {
        return;
    }
    let files = tempfile::tempdir().unwrap();
    let text = "[tools]\nrename = { read_file = \"open_file\" }\n";
    let variant = write(&files, "rename.toml", text);
    let extra = ["--variant", &variant];
    let (out, requests, _) = run_program(&count_program("open_file"), &extra).await;
    assert!(program_result(&requests).contains("matching 20"), "{out:#}");
    let inner = &out["code_mode"]["programs"][0]["inner"];
    assert_eq!(inner[0]["name"], "read_file");
}

#[tokio::test]
async fn code_mode_off_changes_nothing_and_on_shows_the_tool() {
    let daemon = Daemon::start("").await;
    let plain = daemon.print_prompt(&[]).await.json;
    let off = daemon.print_prompt(&["--flag", "code_mode=off"]).await.json;
    assert_eq!(plain["prompt_hash"], off["prompt_hash"]);
    assert_eq!(plain["tools"], off["tools"]);
    assert!(!tool_names(&off).contains(&"run_script".to_string()));
    assert!(off["code_mode"].is_null());
    if !worker_built() {
        return;
    }
    let on = daemon.print_prompt(&["--flag", "code_mode=on"]).await.json;
    assert!(tool_names(&on).contains(&"run_script".to_string()));
    let prompt = on["system_prompt"].as_str().unwrap();
    assert!(prompt.contains("write a run_script program"), "{prompt}");
}
/// The two arms of an escalation comparison over three tasks differ only by `--escalation`, and
/// the user's own `[escalation]` config binds neither of them.
#[tokio::test]
async fn escalation_arms_differ_only_by_the_flag_and_config_never_binds() {
    let daemon = Daemon::start("[escalation]\nprofile = \"consul\"\n").await;
    for task in [
        "Find the failing test.",
        "Read the parser.",
        "Name the bug.",
    ] {
        let mut arms = Vec::new();
        for package in ["std:default", "std:consul_escalation"] {
            let workspace = tempfile::tempdir().unwrap();
            let (url, _seen) = endpoint(vec![text_body("Done.")]).await;
            let outcome = daemon
                .run(&run_args(
                    task,
                    workspace.path(),
                    &url,
                    &[
                        "--json",
                        "--context-tokens",
                        "32768",
                        "--escalation",
                        package,
                    ],
                ))
                .await;
            assert_eq!(outcome.code, 0, "{:#}", outcome.json);
            arms.push(outcome.json);
        }
        for arm in &arms {
            // A run naming no environment is chat: nothing escalates, and the object says so.
            assert_eq!(arm["escalation"]["enabled"], false, "{arm:#}");
        }
        for key in ["prompt_hash", "tools", "final_reply", "exit_reason"] {
            assert_eq!(arms[0][key], arms[1][key], "{key}");
        }
        let told = |arm: &Value| arm["notices"].to_string().matches("work mode only").count();
        assert_eq!((told(&arms[0]), told(&arms[1])), (0, 1));
    }
}

/// RH-LC/E: a suite runs each task in id order on the run's endpoint and prints Ratio's report;
/// unreadable files are usage errors, and a used-up ceiling names what did not start.
#[tokio::test]
async fn a_suite_runs_on_the_endpoint_and_stops_at_its_ceiling() {
    let daemon = Daemon::start(RATIO_ON).await;
    let dir = tempfile::tempdir().unwrap();
    let harness = write(&dir, "probe.ratio", PROBE);
    let suite = write(
        &dir,
        "suite.json",
        r#"{"suite":"s","entry":"turn","tasks":"tasks.jsonl","runs":2,"scorer":"self","pass_at":0.5}"#,
    );
    write(
        &dir,
        "tasks.jsonl",
        "{\"id\":\"b\",\"text\":\"second\"}\n{\"id\":\"a\",\"text\":\"first\"}\n",
    );
    let tapes = dir.path().join("tapes").display().to_string();
    let (url, seen) = endpoint(vec![text_body("yes")]).await;
    let arguments = |suite: &str, extra: &[&str]| {
        let mut list = strings(&["--headless", "--suite", suite, "--root-model", &url]);
        list.extend(strings(&["--harness", &harness, "--no-wall"]));
        list.extend(strings(extra));
        list
    };
    let done = daemon
        .run(&arguments(&suite, &["--keep-tapes", &tapes]))
        .await;
    assert_eq!(done.code, 0, "{:#}", done.json);
    let report: Value =
        serde_json::from_str(done.json["suite"]["report"].as_str().unwrap()).unwrap();
    assert_eq!(report["tasks"][0]["id"], "a");
    assert_eq!(report["tasks"][1]["id"], "b");
    assert_eq!(seen.lock().unwrap().len(), 4);
    assert_eq!(std::fs::read_dir(&tapes).unwrap().count(), 4);

    let missing = dir.path().join("none.json").display().to_string();
    assert_eq!(daemon.run(&arguments(&missing, &[])).await.code, 2);
    assert_eq!(seen.lock().unwrap().len(), 4);

    // The first call's 160 tokens use the ceiling up: no further run starts.
    let stopped = daemon
        .run(&arguments(&suite, &["--token-ceiling", "100"]))
        .await;
    assert_eq!(stopped.code, 1);
    let error = stopped.json["suite"]["error"].as_str().unwrap();
    assert!(error.contains("a#1, b#0, b#1"), "{error}");
    assert_eq!(seen.lock().unwrap().len(), 5);
}
