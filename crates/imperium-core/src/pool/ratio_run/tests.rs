use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use imperium_api::{FunctionCall, ToolCall};
use imperium_config::{Config, Layer};
use imperium_protocol::methods::PoolWorkerReport;
use imperium_remote_proto::keys::RelaySigningKey;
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

/// The calls of one run: a read, a command and another one.
fn calls() -> Vec<(&'static str, Value)> {
    vec![
        ("read_file", json!({"path": "a.txt"})),
        ("run_command", json!({"command": "rm a.txt"})),
        ("run_command", json!({"command": "ls"})),
    ]
}

/// What a task did: every event, the commands run and what the model was sent. Each command is
/// denied the first time it is asked and allowed after.
async fn done(start: PoolSessionStart) -> (Vec<Value>, Vec<String>, Vec<Value>) {
    on_worker(start, calls(), &[]).await
}

/// [`done`] with a model that calls `calls`, on a worker that is sent `carried` once it started.
async fn on_worker(
    start: PoolSessionStart,
    calls: Vec<(&'static str, Value)>,
    carried: &[Decision],
) -> (Vec<Value>, Vec<String>, Vec<Value>) {
    let folder = tempfile::tempdir().unwrap();
    let script = Arc::new(Script {
        calls: Mutex::new(calls.into()),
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
    let epoch = start.epoch;
    sessions
        .start("peer", start, "m".into(), lease, place, runner, attach)
        .unwrap();
    // The task has not run yet: this thread has not yielded.
    for answer in carried {
        assert!(!sessions.decide("peer", answer), "nothing was asked yet");
    }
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
                epoch,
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
    // Made before the count is read: its hash judges the default list, if nothing has yet.
    let mut start = start(true);
    let before = JUDGED.with(std::cell::Cell::get);
    let first = accepted(&listed);
    assert!(first.contains_key(PROFILE));
    assert_eq!(accepted(&listed), first);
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

const WORKER_A: &[u8] = b"worker a";
const WORKER_B: &[u8] = b"worker b";

/// The lines of the tape a run sent before the request `at` was made (all of them for `None`).
fn tape_before(events: &[Value], at: Option<usize>) -> Vec<String> {
    let mut lines = Vec::new();
    let mut asked = 0;
    for event in events {
        if event["kind"] == "permission_request" {
            if at == Some(asked) {
                break;
            }
            asked += 1;
        }
        if event["kind"] == "tape" {
            let batch = event["lines"].as_array().unwrap();
            lines.extend(batch.iter().map(|line| line.as_str().unwrap().to_string()));
        }
    }
    lines
}

/// An answer as the sender keeps it beside the call: signed by `key` for worker A.
fn kept_answer(key: &RelaySigningKey, call_id: &str, arguments: &Value, allow: bool) -> String {
    let mut decision = Decision {
        task_id: "t".into(),
        epoch: 0,
        call_id: call_id.into(),
        digest: approvals::digest("run_command", arguments),
        allow,
        signature: String::new(),
    };
    approvals::sign(&mut decision, key, WORKER_A);
    let request = json!({"tool": "run_command", "arguments": arguments});
    json!({"pool_decision": decision, "request": request}).to_string()
}

/// The answers of a run of [`done`] as the sender keeps them: the first denied, the rest allowed.
fn kept_answers(key: &RelaySigningKey, events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event["kind"] == "permission_request")
        .enumerate()
        .map(|(at, event)| {
            let call_id = event["call_id"].as_str().unwrap();
            kept_answer(key, call_id, &event["arguments"], at > 0)
        })
        .collect()
}

/// A pool whose task `t` runs on the computer `a` with a lease of 30 seconds.
fn pool_with_task(writer: bool, heard: Instant) -> (tempfile::TempDir, Arc<Pool>) {
    let dir = tempfile::tempdir().unwrap();
    let pool = Pool::load(dir.path().to_path_buf(), std::sync::Weak::new()).unwrap();
    lock(&pool.handoffs).track("a", "t", 0, 30, writer, heard);
    (dir, Arc::new(pool))
}

/// Moves the task of [`pool_with_task`] to worker B at `now`, its run one hour old.
fn moved(
    pool: &Pool,
    kept: &[String],
    key: &RelaySigningKey,
    now: Instant,
) -> Result<Onward, String> {
    let left = Left {
        task_id: "t",
        kept,
        worker: WORKER_A,
        started_ms: 1_000,
        profile_hash: &hash(),
    };
    let on = pool.ratio_resume_on();
    let mut handoffs = lock(&pool.handoffs);
    onward(
        &mut handoffs,
        on,
        &left,
        "b",
        WORKER_B,
        30,
        key,
        now,
        3_601_000,
    )
}

/// The start that goes to worker B.
fn start_on_b(onward: &Onward) -> PoolSessionStart {
    PoolSessionStart {
        epoch: onward.epoch,
        transcript: Some(onward.transcript.clone()),
        ..start(true)
    }
}

#[tokio::test]
async fn an_interrupted_run_goes_on_at_another_worker_once_the_old_one_has_stopped() {
    let key = RelaySigningKey::generate();
    let (first, _, _) = done(start(true)).await;
    // The cut comes before any call: the tape holds its header alone.
    let mut kept = vec![tape_before(&first, None)[0].clone()];
    kept.extend(kept_answers(&key, &first));
    // A worker's own answer, signed with a key that is not this computer's.
    let minted = json!({"command": "echo minted"});
    kept.push(kept_answer(
        &RelaySigningKey::generate(),
        "4-1",
        &minted,
        true,
    ));
    let heard = Instant::now();
    let (_dir, pool) = pool_with_task(false, heard);
    let early = heard + Duration::from_secs(39);
    assert!(moved(&pool, &kept, &key, early).is_err());
    let onward = moved(&pool, &kept, &key, heard + Duration::from_secs(40)).unwrap();
    assert_eq!(onward.epoch, 1);
    assert_eq!(onward.answers.len(), 2, "the worker-minted one is carried");
    for answer in &onward.answers {
        assert!(approvals::signed(answer, &key.public(), WORKER_B));
        assert!(!approvals::signed(answer, &key.public(), WORKER_A));
        assert_eq!(answer.epoch, 1);
    }
    // The time the worker was away counts.
    assert_eq!(onward.transcript["resume"]["since_start_ms"], 3_600_000);

    let (events, ran, seen) = on_worker(start_on_b(&onward), calls(), &onward.answers).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    assert!(
        events.iter().all(|e| e["kind"] != "permission_request"),
        "{events:?}"
    );
    assert_eq!(ran, ["ls"]);
    assert!(seen.last().unwrap().to_string().contains("did not allow"));
}

#[tokio::test]
async fn an_allow_of_a_call_the_kept_tape_issued_does_not_run_a_later_one() {
    let key = RelaySigningKey::generate();
    let (first, ran, _) = done(start(true)).await;
    assert_eq!(ran, ["ls"]);
    // Cut after `ls` was issued and before its result, its allow held by the sender.
    let mut kept = tape_before(&first, Some(1));
    kept.extend(kept_answers(&key, &first));
    let heard = Instant::now();
    let (_dir, pool) = pool_with_task(false, heard);
    let onward = moved(&pool, &kept, &key, heard + Duration::from_secs(40)).unwrap();
    assert!(onward.answers.iter().all(|answer| !answer.allow));

    // The new worker's model tries `ls` again: it is asked, and this time denied.
    let again = vec![("run_command", json!({"command": "ls"}))];
    let (events, ran, _) = on_worker(start_on_b(&onward), again, &onward.answers).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    assert_eq!(ran, Vec::<String>::new(), "a command ran unasked");
    let asked = events.iter().filter(|e| e["kind"] == "permission_request");
    assert_eq!(asked.count(), 1, "{events:?}");
}

#[tokio::test]
async fn a_tape_of_another_version_of_the_profile_is_not_resumed_and_the_brief_runs_again() {
    let key = RelaySigningKey::generate();
    let (first, _, _) = done(start(true)).await;
    let kept = tape_before(&first, None);
    let heard = Instant::now();
    let (_dir, pool) = pool_with_task(false, heard);
    let mut onward = moved(&pool, &kept, &key, heard + Duration::from_secs(40)).unwrap();
    onward.transcript["resume"]["profile_hash"] = json!("0".repeat(64));

    let (events, _, seen) = on_worker(start_on_b(&onward), calls(), &onward.answers).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    let said = json!(events).to_string();
    assert!(said.contains("another version of the profile"), "{said}");
    assert!(
        seen[0].to_string().contains("List the files."),
        "{}",
        seen[0]
    );
}

#[tokio::test]
async fn the_time_a_worker_was_away_counts_against_the_runs_limit() {
    let key = RelaySigningKey::generate();
    let (first, _, _) = done(start(true)).await;
    // The shipped profiles set no time limit of their own: the header is given one of half an
    // hour, and the run is one hour old when it moves.
    let mut header: Value = serde_json::from_str(&tape_before(&first, None)[0]).unwrap();
    header["caps"]["wall"] = json!(1_800_000_000_u64);
    let kept = [header.to_string()];
    let heard = Instant::now();
    let (_dir, pool) = pool_with_task(false, heard);
    let onward = moved(&pool, &kept, &key, heard + Duration::from_secs(40)).unwrap();

    let (events, ran, seen) = on_worker(start_on_b(&onward), calls(), &onward.answers).await;
    let last = events.last().unwrap();
    assert_eq!(last["kind"], "failed", "{events:?}");
    assert!(last.to_string().contains("time limit ran out"), "{last}");
    assert!(ran.is_empty() && seen.is_empty(), "{ran:?} {seen:?}");
}

#[tokio::test]
async fn a_call_with_an_unknown_outcome_at_the_cut_fails_and_is_not_run_again() {
    let key = RelaySigningKey::generate();
    let (first, ran, _) = done(start(true)).await;
    assert_eq!(ran, ["ls"]);
    // Cut after `ls` was issued and before its result: the second request is its.
    let mut kept = tape_before(&first, Some(1));
    let held = kept.len();
    kept.extend(kept_answers(&key, &first));
    let heard = Instant::now();
    let (_dir, pool) = pool_with_task(false, heard);
    let onward = moved(&pool, &kept, &key, heard + Duration::from_secs(40)).unwrap();

    let (events, ran, seen) = on_worker(start_on_b(&onward), Vec::new(), &onward.answers).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    assert_eq!(ran, Vec::<String>::new());
    assert!(
        events
            .iter()
            .all(|e| !matches!(e["kind"].as_str(), Some("tool" | "permission_request"))),
        "{events:?}"
    );
    assert!(seen[0].to_string().contains("interrupted"), "{}", seen[0]);
    // The new lines follow those the sender holds.
    let batch = events.iter().find(|e| e["kind"] == "tape").unwrap();
    assert_eq!(batch["from"], held);
}

#[tokio::test]
async fn a_tape_of_another_ratio_version_is_refused_and_the_brief_runs_again() {
    let (first, _, _) = done(start(true)).await;
    let header = tape_before(&first, None)[0].clone();
    let mut other: Value = serde_json::from_str(&header).unwrap();
    other["ratio"] = json!("0.0.1");
    let mut going = start(true);
    going.transcript = Some(json!({"resume": {
        "lines": [other.to_string()], "since_start_ms": 0, "profile_hash": hash(),
    }}));
    let (events, _, seen) = on_worker(going.clone(), Vec::new(), &[]).await;
    assert_eq!(events.last().unwrap()["kind"], "done", "{events:?}");
    assert!(
        events.iter().any(|e| e["text"]
            .as_str()
            .is_some_and(|text| text.contains("another version of Ratio"))),
        "{events:?}"
    );
    assert!(seen[0].to_string().contains("List the files."));
    // Another closure hash is refused before anything runs.
    going.profile_hash = Some("0".repeat(64));
    let said = check(&settings(), true, &mut going).unwrap_err();
    assert!(said.contains("closure hash differs"), "{said}");
}

#[tokio::test]
async fn with_the_seam_off_no_run_is_moved_or_gone_on_with() {
    let key = RelaySigningKey::generate();
    let heard = Instant::now();
    let (_dir, pool) = pool_with_task(false, heard);
    pool.turn_ratio_resume_off();
    let said = moved(&pool, &[], &key, heard + Duration::from_secs(40)).unwrap_err();
    assert!(said.contains("resumes no run"), "{said}");
    // The task stays where it was.
    let task = imperium_protocol::methods::PoolTaskRef {
        task_id: "t".into(),
        epoch: 0,
    };
    assert!(lock(&pool.handoffs).frame("a", &task, heard));
    let mut going = start(true);
    going.transcript = Some(json!({"resume": {"lines": ["{}"], "since_start_ms": 0}}));
    let said = check(&settings(), false, &mut going).unwrap_err();
    assert!(said.contains("runs no profiles"), "{said}");
    going.transcript = Some(json!([{"role": "user", "content": "x"}]));
    let said = check(&settings(), true, &mut going).unwrap_err();
    assert!(said.contains("from its brief"), "{said}");
}

#[tokio::test]
async fn a_writer_does_not_move_to_another_worker_by_itself() {
    let heard = Instant::now();
    let (_dir, pool) = pool_with_task(true, heard);
    let later = heard + Duration::from_secs(1_000);
    assert!(!lock(&pool.handoffs).resumes_by_itself("t", true, later));
}

#[tokio::test]
async fn a_line_added_to_the_audit_file_carries_no_answer_to_the_new_worker() {
    let key = RelaySigningKey::generate();
    let heard = Instant::now();
    let (dir, pool) = pool_with_task(false, heard);
    let command = json!({"command": "ls"});
    let added = json!({"event": "approval", "task_id": "t", "call_id": "1-1",
        "digest": approvals::digest("run_command", &command), "allow": true});
    std::fs::write(dir.path().join("audit.jsonl"), format!("{added}\n")).unwrap();
    // The same approval on the tape, as a worker would make it up: without a signature.
    let unsigned = json!({"pool_decision": {"task_id": "t", "epoch": 0, "call_id": "1-1",
        "digest": approvals::digest("run_command", &command), "allow": true, "signature": ""},
        "request": {"tool": "run_command", "arguments": command}});
    let kept = [unsigned.to_string()];
    let onward = moved(&pool, &kept, &key, heard + Duration::from_secs(40)).unwrap();
    assert!(onward.answers.is_empty());
}

#[tokio::test]
async fn an_answer_nobody_asked_for_counts_only_in_a_resumed_run() {
    let answer = Decision {
        task_id: "t".into(),
        epoch: 0,
        call_id: "9-1".into(),
        digest: approvals::digest("run_command", &json!({"command": "ls"})),
        allow: true,
        signature: String::new(),
    };
    let (events, _, _) = on_worker(start(true), calls(), &[answer]).await;
    let asked = events.iter().filter(|e| e["kind"] == "permission_request");
    assert_eq!(asked.count(), 2);
}
