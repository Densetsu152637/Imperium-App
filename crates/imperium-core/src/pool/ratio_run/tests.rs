use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use imperium_api::{FunctionCall, ToolCall};
use imperium_config::{Config, Layer};
use imperium_protocol::methods::PoolWorkerReport;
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
    assert!(seen[0].to_string().contains(PROFILE_TEXT));
    let mut next = 0;
    let tape: Vec<&Value> = events.iter().filter(|e| e["kind"] == "tape").collect();
    assert!(tape.len() > 1, "the tape came only once");
    for batch in tape {
        assert_eq!(batch["from"], next);
        next += batch["lines"].as_array().unwrap().len();
    }
    assert!(next > 0);
}

/// The profile's own text: the plain loop says nothing of an executor.
const PROFILE_TEXT: &str = "Apparitor, an executor";

#[tokio::test]
async fn a_profile_changes_no_right() {
    let (with, ran_with, seen_with) = done(start(true)).await;
    let (without, ran_without, seen_without) = done(start(false)).await;
    assert!(seen_with[0].to_string().contains(PROFILE_TEXT));
    assert!(!seen_without[0].to_string().contains(PROFILE_TEXT));
    assert_eq!(acts(&with), acts(&without));
    assert_eq!(ran_with, ran_without);
    assert!(without.iter().all(|event| event["kind"] != "tape"));
}

#[tokio::test]
async fn a_start_without_a_tape_key_sends_no_tape() {
    let mut quiet = start(true);
    quiet.tape_key = None;
    let (events, _, seen) = done(quiet).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    assert!(seen[0].to_string().contains(PROFILE_TEXT));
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

#[test]
fn the_built_in_packages_are_reported_with_their_closure_hashes() {
    let nowhere = tempfile::tempdir().unwrap();
    let found = harnesses::resolve("std:default", nowhere.path()).unwrap();
    assert_eq!(
        accepted(&settings()).get("std:default"),
        Some(&found.program.closure_hash)
    );
}

#[test]
fn a_second_report_does_not_judge_the_packages_again() {
    let mut listed = settings();
    // A list no other test uses, so nothing has judged it yet.
    listed.profile.remote = vec!["shipped".into(), "user:only-of-this-test".into()];
    let before = JUDGED.with(std::cell::Cell::get);
    let first = accepted(&listed);
    assert!(first.contains_key(PROFILE));
    assert_eq!(accepted(&listed), first);
    let mut start = start(true);
    assert_eq!(check(&listed, true, &mut start), Ok(()));
    assert_eq!(JUDGED.with(std::cell::Cell::get), before + 1);
}

/// A daemon in this process, taking pool work on loopback when it is turned on.
struct Computer {
    daemon: Arc<DaemonState>,
    _home: tempfile::TempDir,
}

impl Computer {
    fn new(mut settings: Settings) -> Computer {
        settings.pool.worker.when = imperium_config::PoolAvailability::Always;
        settings.pool.worker.gpu = imperium_config::PoolGpuUse::Share;
        let home = tempfile::tempdir().unwrap();
        let daemon = DaemonState::with_secrets(
            imperium_config::Paths::under(home.path()),
            settings,
            None,
            Arc::new(imperium_config::MemorySecrets::new()),
        );
        Computer {
            daemon,
            _home: home,
        }
    }

    fn pool(&self) -> Arc<Pool> {
        crate::pool::of(&self.daemon).unwrap()
    }
}

/// Pairs `primary` with `worker`, turns the worker on and returns its id and first report.
async fn connected(worker: &Computer, primary: &Computer) -> (String, PoolWorkerReport) {
    let loopback = "127.0.0.1:0".parse().unwrap();
    let code = crate::pool::begin(&worker.daemon, Some(loopback), crate::pool::CODE_LIFETIME)
        .await
        .unwrap();
    crate::pool::accept(&primary.daemon, &code.to_string())
        .await
        .unwrap();
    crate::pool::enable(&worker.daemon, true, Some(loopback), Some(true))
        .await
        .unwrap();
    let pool = primary.pool();
    let limit = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(found) = pool.workers().into_iter().next()
            && let Some(report) = found.report
        {
            return (found.id, report);
        }
        assert!(Instant::now() < limit, "no report: {:?}", pool.workers());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Offers `worker` a task with the profile and a tape key and starts it; why it did not start.
async fn refusal(primary: &Computer, worker: &str) -> String {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("a.txt"), "inside").unwrap();
    let ask = imperium_models::RemoteAsk {
        worker: worker.to_string(),
        model: "m".into(),
        session: "s1".into(),
        project: project.path().to_path_buf(),
        guarded: Arc::new(|_| false),
        profile: Some((PROFILE.to_string(), hash())),
        tape_key: Some("07".repeat(32)),
    };
    let pool = Arc::downgrade(&primary.pool());
    let offer = super::super::dispatch::offer(pool, ask).await.unwrap();
    match offer.start(BRIEF.into()).await {
        Ok(_) => panic!("no computer here has a model to run a task with"),
        Err(why) => why,
    }
}

/// What a worker says of a task it would run, but has no model for.
const PAST_THE_PROFILE: &str = "this computer does not offer that model";

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_start_is_refused_by_the_worker_that_does_not_accept_it() {
    let mut none = settings();
    none.profile.remote = Vec::new();
    let (worker, primary) = (Computer::new(none), Computer::new(settings()));
    let (id, report) = connected(&worker, &primary).await;
    assert!(report.profiles.is_empty(), "{:?}", report.profiles);
    let why = refusal(&primary, &id).await;
    assert!(why.contains("`profile.remote`"), "{why}");

    let (worker, primary) = (Computer::new(settings()), Computer::new(settings()));
    let (id, report) = connected(&worker, &primary).await;
    assert_eq!(report.profiles, accepted(&settings()));
    assert_eq!(report.profiles.get(PROFILE), Some(&hash()));
    // Accepted: it goes on to the next thing a task needs.
    let why = refusal(&primary, &id).await;
    assert!(why.contains(PAST_THE_PROFILE), "{why}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_seam_off_the_wire_carries_no_profile() {
    // A worker that would refuse any profile it was sent.
    let mut none = settings();
    none.profile.remote = Vec::new();
    let (worker, primary) = (Computer::new(none), Computer::new(settings()));
    primary.pool().turn_ratio_resume_off();
    let (id, _) = connected(&worker, &primary).await;
    let why = refusal(&primary, &id).await;
    assert!(why.contains(PAST_THE_PROFILE), "{why}");

    // And a worker with the seam off reports none.
    let (worker, primary) = (Computer::new(settings()), Computer::new(settings()));
    worker.pool().turn_ratio_resume_off();
    let (_, report) = connected(&worker, &primary).await;
    assert!(report.profiles.is_empty(), "{:?}", report.profiles);
}
