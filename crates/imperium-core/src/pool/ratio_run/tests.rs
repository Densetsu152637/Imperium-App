use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use imperium_api::{FunctionCall, ToolCall};
use imperium_config::{Config, Layer};
use tokio::time::Instant;

use super::super::approvals::Decision;
use super::super::infer::Deltas;
use super::super::lease::Lease;
use super::super::requests::REPLY;
use super::super::session::{Attach, Commands, Sessions};
use super::*;

const PROFILE: &str = "user:apparitor";
const BRIEF: &str = "Tools: read_file, list_files, run_command\nOutput: text\n1. List the files.";

/// Calls the tools it is given, one a step, then answers `over`. What it was sent is kept.
#[derive(Default)]
struct Script {
    calls: Mutex<VecDeque<(&'static str, Value)>>,
    seen: Mutex<Vec<Value>>,
}

impl Runner for Script {
    fn run(
        &self,
        infer: PoolInfer,
        _: Deltas,
    ) -> Pin<Box<dyn Future<Output = Result<Completion, String>> + Send>> {
        lock(&self.seen).push(infer.request);
        let mut reply = Completion {
            text: "over".to_string(),
            ..Completion::default()
        };
        if let Some((name, arguments)) = lock(&self.calls).pop_front() {
            reply.text = String::new();
            reply.tool_calls = vec![ToolCall {
                id: "1".into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: arguments.to_string(),
                },
            }];
        }
        Box::pin(async move { Ok(reply) })
    }
}

#[derive(Clone, Default)]
struct Ran(Arc<Mutex<Vec<String>>>);

impl Commands for Ran {
    fn run<'a>(&'a self, command: &'a str) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        lock(&self.0).push(command.to_string());
        Box::pin(async { "ran".to_string() })
    }
}

fn settings() -> Settings {
    let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    settings.ratio.enabled = true;
    settings
}

fn hash() -> String {
    accepted(&settings())[PROFILE].clone()
}

fn start(profile: bool) -> PoolSessionStart {
    PoolSessionStart {
        task_id: "t".into(),
        prompt: BRIEF.into(),
        profile: profile.then(|| PROFILE.to_string()),
        profile_hash: profile.then(hash),
        tape_key: profile.then(|| "07".repeat(32)),
        ..PoolSessionStart::default()
    }
}

/// What a task did: every event, the commands run and what the model was sent. Each command is
/// denied the first time it is asked and allowed after.
async fn done(start: PoolSessionStart) -> (Vec<Value>, Vec<String>, Vec<Value>) {
    let folder = tempfile::tempdir().unwrap();
    let script = Arc::new(Script {
        calls: Mutex::new(
            [
                ("read_file", json!({"path": "a.txt"})),
                ("run_command", json!({"command": "rm a.txt"})),
                ("run_command", json!({"command": "ls"})),
            ]
            .into(),
        ),
        ..Script::default()
    });
    std::fs::write(folder.path().join("a.txt"), "inside").unwrap();
    let ran = Ran::default();
    let sessions = Arc::new(Sessions::default());
    let (out, mut replies) = mpsc::unbounded_channel();
    let place = Place {
        workspace: folder.path().to_path_buf(),
        commands: Box::new(ran.clone()),
        git_dir: None,
        run: None,
        grants: Arc::default(),
        writer: None,
        walk_timeout: Duration::from_secs(5),
    };
    let attach = Attach {
        id: 1,
        out,
        heard: Arc::new(Mutex::new(Instant::now())),
    };
    let lease = Lease {
        lease: Duration::from_secs(600),
        orphan: Duration::from_secs(600),
    };
    let runner = Arc::clone(&script) as Arc<dyn Runner>;
    sessions
        .start("peer", start, "m".into(), lease, place, runner, attach)
        .unwrap();
    let mut events = Vec::new();
    let mut asked = 0;
    loop {
        let reply = replies.recv().await.unwrap();
        let event = reply[REPLY]["event"].clone();
        let kind = event["kind"].as_str().unwrap_or_default().to_string();
        if kind == "permission_request" {
            assert!(lock(&ran.0).is_empty(), "a command ran unasked");
            let decision = Decision {
                task_id: "t".into(),
                epoch: 0,
                call_id: event["call_id"].as_str().unwrap().into(),
                digest: event["digest"].as_str().unwrap().into(),
                allow: asked > 0,
                signature: String::new(),
            };
            asked += 1;
            assert!(sessions.decide("peer", &decision));
        }
        if !kind.is_empty() {
            events.push(event);
        }
        if kind == "done" || kind == "failed" {
            break;
        }
    }
    let ran = lock(&ran.0).clone();
    let seen = lock(&script.seen).clone();
    (events, ran, seen)
}

/// The calls a task asked for and ran, without the ids and order numbers of its loop.
fn acts(events: &[Value]) -> Vec<(String, String, String)> {
    events
        .iter()
        .filter(|event| matches!(event["kind"].as_str(), Some("tool" | "permission_request")))
        .map(|event| {
            let text = |key: &str| event[key].to_string();
            (text("kind"), text("tool"), text("arguments"))
        })
        .collect()
}

#[tokio::test]
async fn a_shipped_profile_runs_with_the_sessions_tools_and_each_command_is_asked() {
    let (events, ran, seen) = done(start(true)).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    assert_eq!(ran, ["ls"]);
    let offered: Vec<&str> = seen[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let mut offered = offered;
    offered.sort_unstable();
    assert_eq!(offered, ["list_files", "read_file", "run_command"]);
    // The profile's own text reached the model: the plain loop says nothing of an executor.
    assert!(seen[0].to_string().contains("Apparitor, an executor"));
    let mut next = 0;
    let tape: Vec<&Value> = events.iter().filter(|e| e["kind"] == "tape").collect();
    assert!(tape.len() > 1, "the tape came only once");
    for batch in tape {
        assert_eq!(batch["from"], next);
        next += batch["lines"].as_array().unwrap().len();
    }
    assert!(next > 0);
}

#[tokio::test]
async fn a_profile_changes_no_right() {
    let (with, ran_with, _) = done(start(true)).await;
    let (without, ran_without, _) = done(start(false)).await;
    assert_eq!(acts(&with), acts(&without));
    assert_eq!(ran_with, ran_without);
    assert!(without.iter().all(|event| event["kind"] != "tape"));
}

#[tokio::test]
async fn a_start_without_a_tape_key_sends_no_tape() {
    let mut quiet = start(true);
    quiet.tape_key = None;
    let (events, _, _) = done(quiet).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    assert!(events.iter().all(|event| event["kind"] != "tape"));
}

#[test]
fn the_computer_that_takes_the_work_decides_which_profile_it_runs() {
    let allowed = settings();
    let mut asked = start(true);
    assert_eq!(check(&allowed, true, &mut asked), Ok(()));
    assert!(asked.tape_key.is_some());
    let refused = |settings: &Settings, on, start: &PoolSessionStart, why: &str| {
        let said = check(settings, on, &mut start.clone()).unwrap_err();
        assert!(said.contains(why), "{why}: {said}");
    };
    refused(&allowed, false, &asked, "runs no profiles");
    let mut off = settings();
    off.ratio.enabled = false;
    refused(&off, true, &asked, "ratio.enabled");
    let mut none = settings();
    none.profile.remote = Vec::new();
    refused(&none, true, &asked, "profile.remote");
    let mut changed = asked.clone();
    changed.profile_hash = Some("0".repeat(64));
    refused(&allowed, true, &changed, "closure hash differs");
    let mut own = asked.clone();
    own.profile = Some("user:mine".into());
    refused(&allowed, true, &own, "came with the app");
    let mut secret = settings();
    secret.ratio.secrets.enabled = true;
    let mut kept = start(true);
    assert_eq!(check(&secret, true, &mut kept), Ok(()));
    assert_eq!(kept.tape_key, None);
}

#[test]
fn a_report_names_the_accepted_profiles_and_an_old_start_and_report_have_none() {
    assert!(accepted(&settings()).contains_key(PROFILE));
    let mut none = settings();
    none.profile.remote = Vec::new();
    assert!(accepted(&none).is_empty());
    none = settings();
    none.ratio.enabled = false;
    assert!(accepted(&none).is_empty());
    let old = json!({"cpu": "x", "cpu_cores": 1, "memory_mb": 1, "gpus": [], "models": [],
        "load": "quiet", "available": true});
    let old: imperium_protocol::methods::PoolWorkerReport = serde_json::from_value(old).unwrap();
    assert!(old.profiles.is_empty());
    let wire = serde_json::to_value(start(false)).unwrap().to_string();
    for field in ["profile", "profile_hash", "tape_key"] {
        assert!(!wire.contains(field), "{field}: {wire}");
    }
}
