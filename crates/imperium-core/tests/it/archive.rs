//! Archiving sessions: by hand (kept across restarts, undone by unarchiving), once a watched pull
//! request merges, and after days without activity, never touching sessions that are busy,
//! waiting, pinned, or project agents.

use crate::common::config::unreachable_model_settings as settings;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::routing::post;
use imperium_core::{Connection, DaemonState, SessionOptions};
use imperium_engine::{LaunchFuture, Session, SessionLauncher};
use imperium_github::{FailingPr, GhFuture, GitHub, PrStatus};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent, SessionStatus};
use serde_json::{Value, json};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn daemon(home: &std::path::Path, extra: &str) -> Arc<DaemonState> {
    DaemonState::new(imperium_config::Paths::under(home), settings(extra), None)
}

#[tokio::test]
async fn archived_sessions_stay_archived_across_restarts_until_unarchived() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let first = daemon(home.path(), "");
    let (session, _) = first
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    drop(session);

    let archived = first.archive(&id).unwrap();
    assert!(archived.archived);
    assert!(archived.archived_at.is_some());
    assert!(
        first.session(&id).is_none(),
        "an archived session stops running"
    );
    assert_eq!(first.archived_sessions().len(), 1);
    // Its journal is kept, so its history can still be read.
    assert!(first.archived_history(&id).is_some());
    // Archiving twice changes nothing.
    assert_eq!(
        first.archive(&id).unwrap().archived_at,
        archived.archived_at
    );
    drop(first);

    // After a restart it is listed as archived and not resumed.
    let second = daemon(home.path(), "");
    assert_eq!(second.resume_sessions(), 0);
    let listed = second.archived_sessions();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].session_id, id);
    assert_eq!(listed[0].archived_at, archived.archived_at);

    // Unarchiving resumes it; the next restart continues it as usual.
    let unarchived = second.unarchive(&id).unwrap();
    assert!(!unarchived.archived);
    assert!(second.session(&id).is_some());
    assert!(second.archived_sessions().is_empty());
    drop(second);
    let third = daemon(home.path(), "");
    assert_eq!(third.resume_sessions(), 1);
    assert!(third.archived_sessions().is_empty());

    assert!(third.unarchive("nope").is_err());
    assert!(third.archive("nope").is_err());
}

#[tokio::test]
async fn an_archived_session_keeps_its_ejected_scopes_and_deleting_it_removes_them() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    let sessions = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions");
    let scopes = sessions.join(format!("{id}.scopes"));
    std::fs::create_dir_all(&scopes).unwrap();
    std::fs::write(scopes.join("1.json"), "the whole scope").unwrap();

    state.archive(&id).unwrap();
    assert_eq!(
        std::fs::read_to_string(scopes.join("1.json")).unwrap(),
        "the whole scope",
        "archiving keeps the store, as it keeps the saved results"
    );
    state.delete_session(&id, false).unwrap();
    assert!(!scopes.exists(), "deleting the session deletes the store");
}

#[derive(Debug)]
struct NoLauncher;

impl SessionLauncher for NoLauncher {
    fn launch<'a>(&'a self, _brief: &'a str, _model: Option<&'a str>) -> LaunchFuture<'a> {
        Box::pin(async { Err("not in this test".to_string()) })
    }
}

#[tokio::test]
async fn idle_sessions_are_archived_after_the_set_days_but_not_pinned_busy_or_persistent_ones() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().display().to_string();
    let state = daemon(home.path(), "[sessions]\nauto_archive_after_days = 7");
    let (idle, _) = state.create_session(&dir, None).unwrap();
    let (pinned, _) = state.create_session(&dir, None).unwrap();
    state.set_pinned(&pinned, true).unwrap();
    let (agent, _) = state
        .create_session_with(
            &dir,
            None,
            SessionOptions {
                launcher: Some(Arc::new(NoLauncher)),
                ..SessionOptions::default()
            },
        )
        .unwrap();
    // An environment's persistent agent.
    let (persistent, _) = state
        .create_session_with(
            &dir,
            None,
            SessionOptions {
                persistent: true,
                ..SessionOptions::default()
            },
        )
        .unwrap();
    // A turn against an endpoint that is not there fails and leaves the session needing
    // attention: it waits on the user.
    let (waiting, _) = state.create_session(&dir, None).unwrap();
    waiting.send("hello".into()).unwrap();
    for _ in 0..200 {
        if waiting.status().0 == SessionStatus::NeedsAttention {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(waiting.status().0, SessionStatus::NeedsAttention);
    // A session the user stopped is paused, not idle-done: only the idle check archives it.
    let (stopped, _) = state.create_session(&dir, None).unwrap();
    stopped.stop();
    assert_eq!(stopped.status().0, SessionStatus::Paused);
    assert!(!state.may_auto_archive(&stopped));

    let now = SystemTime::now();
    // Not idle long enough yet.
    assert!(state.archive_idle_sessions(now + DAY * 6).is_empty());
    let mut archived = state.archive_idle_sessions(now + DAY * 8);
    archived.sort();
    let mut expected = vec![idle.id().to_string(), stopped.id().to_string()];
    expected.sort();
    assert_eq!(archived, expected);
    for kept in [&pinned, &agent, &persistent, &waiting] {
        assert!(
            state.session(kept.id()).is_some(),
            "{} was archived",
            kept.id()
        );
    }
    // Agents are not archived by hand either.
    assert!(state.archive(agent.id()).is_err());
    assert!(state.archive(persistent.id()).is_err());
}

#[tokio::test]
async fn inactivity_archiving_is_off_by_default() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    assert!(
        state
            .archive_idle_sessions(SystemTime::now() + DAY * 365)
            .is_empty()
    );
}

#[derive(Debug, Default)]
struct FakeGitHub {
    merged: AtomicBool,
}

impl GitHub for FakeGitHub {
    fn failing_prs<'a>(&'a self, _repo: &'a str) -> GhFuture<'a, Vec<FailingPr>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn failure_log<'a>(&'a self, _repo: &'a str, _url: &'a str) -> GhFuture<'a, String> {
        Box::pin(async { Ok(String::new()) })
    }

    fn pr_state<'a>(&'a self, _repo: &'a str, _number: u64) -> GhFuture<'a, String> {
        let merged = self.merged.load(Ordering::SeqCst);
        Box::pin(async move { Ok(if merged { "MERGED" } else { "OPEN" }.to_string()) })
    }

    fn pr_status<'a>(&'a self, _repo: &'a str, number: u64) -> GhFuture<'a, PrStatus> {
        let merged = self.merged.load(Ordering::SeqCst);
        Box::pin(async move {
            Ok(PrStatus {
                node_id: String::new(),
                number,
                title: "A change".into(),
                url: String::new(),
                state: if merged { "MERGED" } else { "OPEN" }.into(),
                is_draft: false,
                head_ref: "feature".into(),
                head_sha: "abc".into(),
                base_ref: "main".into(),
                is_in_merge_queue: false,
                review_decision: None,
                mergeable: "MERGEABLE".into(),
                merge_state: "CLEAN".into(),
                auto_merge: None,
                checks: Vec::new(),
            })
        })
    }
}

async fn watch_until_merged(extra: &str) -> (Arc<DaemonState>, String, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), extra);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    state.watch(&session, Some(("owner/repo".into(), 7)));
    let github = Arc::new(FakeGitHub::default());
    state
        .pr_monitor()
        .start(&state, github.clone(), Duration::from_millis(30));
    github.merged.store(true, Ordering::SeqCst);
    for _ in 0..100 {
        if session.status().0 == SessionStatus::Merged {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(session.status().0, SessionStatus::Merged);
    // Give the watcher a moment past the merge.
    tokio::time::sleep(Duration::from_millis(100)).await;
    (state, session.id().to_string(), home)
}

#[tokio::test]
async fn a_merged_pull_request_archives_its_session() {
    let (state, id, _home) = watch_until_merged("").await;
    assert!(state.session(&id).is_none());
    let archived = state.archived_sessions();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].session_id, id);
    assert_eq!(archived[0].status, SessionStatus::Merged);
}

#[tokio::test]
async fn archiving_on_merge_can_be_turned_off() {
    let (state, id, _home) =
        watch_until_merged("[sessions]\nauto_archive_on_pr_close = false").await;
    assert!(state.session(&id).is_some());
    assert!(state.archived_sessions().is_empty());
}

/// The settings of a second endpoint, `live`, for the tests whose turns reach a model.
fn live(url: &str) -> String {
    format!("[endpoints.live]\nbase_url = \"{url}\"\n[permissions]\nmode = \"ask\"")
}

async fn serve(app: Router) -> String {
    crate::common::http::serve_chat(app).await
}

struct CountDrop(Arc<AtomicUsize>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Waits up to 15 s for `done`.
async fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what}: not within 15 s");
}

/// Whether the archived session's journal holds an event `wanted` picks.
fn journalled(state: &DaemonState, id: &str, wanted: impl Fn(&SessionEvent) -> bool) -> bool {
    state
        .archived_history(id)
        .expect("archived")
        .iter()
        .any(|event| wanted(&event.event))
}

#[tokio::test]
async fn archiving_a_session_with_a_running_turn_stops_it_and_gives_up_its_call() {
    let (sent, dropped) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let (calls, ends) = (Arc::clone(&sent), Arc::clone(&dropped));
    // A model that never answers.
    let url = serve(Router::new().route(
        "/v1/chat/completions",
        // Takes the body: the server does not see that a client left while one is unread.
        post(move |_: String| {
            let held = CountDrop(Arc::clone(&ends));
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                let _held = held;
                std::future::pending::<String>().await
            }
        }),
    ))
    .await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &live(&url));
    let (session, _) = state
        .create_session(&project.path().display().to_string(), Some("live:m"))
        .unwrap();
    let id = session.id().to_string();
    session.send("work".into()).unwrap();
    drop(session);
    eventually("the model call", || sent.load(Ordering::SeqCst) == 1).await;

    let archived = state.archive(&id).unwrap();
    assert!(archived.archived);
    assert_eq!(archived.status, SessionStatus::Idle);
    assert!(state.session(&id).is_none());
    assert!(journalled(&state, &id, |event| matches!(
        event,
        SessionEvent::WorkStopped {}
    )));
    eventually("the call given up", || dropped.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(sent.load(Ordering::SeqCst), 1, "no call after the archive");
    drop(state);

    // A restart keeps it archived. Unarchived, it is ready for work, not stopped.
    let second = daemon(home.path(), &live(&url));
    assert_eq!(second.resume_sessions(), 0);
    assert_eq!(second.archived_sessions().len(), 1);
    second.unarchive(&id).unwrap();
    assert!(!second.session(&id).unwrap().is_stopped());
}

/// A model whose every answer is a call that writes `b.txt`.
async fn serve_a_write() -> String {
    serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let arguments = serde_json::json!({"path": "b.txt", "content": "x"}).to_string();
            let chunk = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "w",
                "function": {"name": "write_file", "arguments": arguments}}]}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }),
    ))
    .await
}

#[tokio::test]
async fn archiving_a_session_that_waits_on_a_permission_takes_the_request_back() {
    let url = serve_a_write().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &live(&url));
    let (session, _) = state
        .create_session(&project.path().display().to_string(), Some("live:m"))
        .unwrap();
    let id = session.id().to_string();
    session.send("write".into()).unwrap();
    eventually("the permission request", || session.is_asking()).await;
    drop(session);

    assert!(state.archive(&id).unwrap().archived);
    eventually("the request taken back", || {
        journalled(&state, &id, |event| {
            matches!(event, SessionEvent::PermissionWithdrawn { .. })
        })
    })
    .await;
    assert!(state.session(&id).is_none());
    assert!(!project.path().join("b.txt").exists());
}

#[tokio::test]
async fn an_asking_session_keeps_its_journal_until_its_request_is_taken_back() {
    let url = serve_a_write().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &live(&url));
    let (session, _) = state
        .create_session(&project.path().display().to_string(), Some("live:m"))
        .unwrap();
    let id = session.id().to_string();
    session.send("write".into()).unwrap();
    eventually("the permission request", || session.is_asking()).await;

    state.archive(&id).unwrap();
    // Nothing has run since on this single thread: the old session has yet to write the
    // withdrawal, so no second writer may open its journal.
    assert!(state.unarchive(&id).is_err());
    eventually("the unarchive", || state.unarchive(&id).is_ok()).await;
    let (history, _events) = state.session(&id).unwrap().subscribe_with_history();
    assert!(
        history
            .iter()
            .any(|e| matches!(e.event, SessionEvent::PermissionWithdrawn { .. })),
        "the request was left open"
    );
}

/// How a session goes while something waits for it.
#[derive(Clone, Copy)]
enum Goes {
    Archived,
    Deleted,
}

impl Goes {
    fn take(self, state: &DaemonState, id: &str) {
        match self {
            Goes::Archived => assert!(state.archive(id).unwrap().archived),
            // Whether every file could go at once is not what this is about.
            Goes::Deleted => drop(state.delete_session(id, false)),
        }
        assert!(state.session(id).is_none());
    }

    /// What a wait for the session's turn ends with.
    fn why(self) -> &'static str {
        match self {
            Goes::Archived => "the session was archived",
            Goes::Deleted => "the session was deleted",
        }
    }
}

/// Takes away an unattended session (as a scheduled run starts it) while the approval card of its
/// write waits: the card goes, the run ends, and nothing keeps the session.
async fn gone_with_a_card_waiting(goes: Goes, stopped_by_the_user: bool) {
    let url = serve_a_write().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &live(&url));
    let (running, dir) = (Arc::clone(&state), project.path().display().to_string());
    let run = tokio::spawn(async move {
        running
            .run_prompt(
                &dir,
                Some("live:m"),
                "write".into(),
                SessionOptions::default(),
                Duration::from_secs(600),
            )
            .await
    });
    eventually("the approval card", || state.approvals().list().len() == 1).await;
    let session = state.sessions().pop().unwrap();
    let id = session.id().to_string();
    if stopped_by_the_user {
        session.stop();
    }
    let kept = Arc::downgrade(&session);
    drop(session);

    goes.take(&state, &id);
    assert!(state.approvals().list().is_empty(), "a stale card was left");
    let (ok, message, _) = tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .expect("the run ends with the session")
        .unwrap();
    assert!(!ok);
    assert_eq!(message, goes.why());
    eventually("the session let go", || kept.upgrade().is_none()).await;
    assert!(!project.path().join("b.txt").exists());
}

#[tokio::test]
async fn archiving_a_scheduled_run_takes_its_approval_card_back_and_ends_the_run() {
    gone_with_a_card_waiting(Goes::Archived, false).await;
}

#[tokio::test]
async fn archiving_a_run_the_user_had_stopped_takes_its_approval_card_back() {
    gone_with_a_card_waiting(Goes::Archived, true).await;
}

#[tokio::test]
async fn deleting_a_scheduled_run_takes_its_approval_card_back_and_ends_the_run() {
    gone_with_a_card_waiting(Goes::Deleted, false).await;
}

#[tokio::test]
async fn deleting_a_run_the_user_had_stopped_takes_its_approval_card_back() {
    gone_with_a_card_waiting(Goes::Deleted, true).await;
}

/// A scheduled run in a model call that never comes back ends with its session as well.
async fn gone_during_a_model_call(goes: Goes) {
    let (url, asked, given_up) = serve_questions().await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &live(&url));
    let (running, dir) = (Arc::clone(&state), project.path().display().to_string());
    let run = tokio::spawn(async move {
        let options = SessionOptions::default();
        let limit = Duration::from_secs(600);
        running
            .run_prompt(&dir, Some("live:m"), QUESTION.into(), options, limit)
            .await
    });
    eventually("the model call", || asked.load(Ordering::SeqCst) == 1).await;
    let session = state.sessions().pop().unwrap();
    let (id, kept) = (session.id().to_string(), Arc::downgrade(&session));
    drop(session);

    goes.take(&state, &id);
    let (ok, message, _) = tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .expect("the run ends with the session")
        .unwrap();
    assert!(!ok);
    assert_eq!(message, goes.why());
    eventually("the call given up", || given_up.load(Ordering::SeqCst) == 1).await;
    eventually("the session let go", || kept.upgrade().is_none()).await;
}

#[tokio::test]
async fn archiving_a_scheduled_run_during_a_model_call_ends_the_run() {
    gone_during_a_model_call(Goes::Archived).await;
}

#[tokio::test]
async fn deleting_a_scheduled_run_during_a_model_call_ends_the_run() {
    gone_during_a_model_call(Goes::Deleted).await;
}

/// How a question to a knowledge agent begins when its fork reads it.
const QUESTION: &str = "This question comes from";

/// A model that never answers a message with [`QUESTION`] in it: how many it was sent, and
/// how many of them were given up. A root told to `hand over` starts a subagent; anything else is
/// answered at once.
async fn serve_questions() -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let (asked, given_up) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let (calls, ends) = (Arc::clone(&asked), Arc::clone(&given_up));
    let url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let (calls, ends) = (Arc::clone(&calls), Arc::clone(&ends));
            async move {
                let last = body["messages"]
                    .as_array()
                    .and_then(|messages| messages.last().cloned())
                    .unwrap_or_default();
                let said = last["content"].as_str().unwrap_or_default();
                let answer = if said.contains(QUESTION) {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let _held = CountDrop(ends);
                    std::future::pending::<String>().await
                } else if last["role"] == "user" && said.contains("hand over") {
                    tool_calls(&[("spawn_agent", json!({"brief": "learn it"}))])
                } else {
                    event_stream(json!({"content": "learned"}))
                };
                ([("content-type", "text/event-stream")], answer)
            }
        }),
    ))
    .await;
    (url, asked, given_up)
}

/// The answer to one request on `connection`, whenever it comes.
fn rpc(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> impl Future<Output = Response> + Send + 'static {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    async move {
        match (handled.response, handled.deferred) {
            (Some(response), _) => response,
            (None, Some(deferred)) => deferred.await,
            (None, None) => panic!("no reply"),
        }
    }
}

/// Takes away an otherwise idle session while a question to its knowledge agent is answered: the
/// question ends, its model call is given up, and nothing keeps the session.
async fn gone_during_a_question(goes: Goes) {
    let (url, asked, given_up) = serve_questions().await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &live(&url));
    let session = handed_over_to_the_end(&state, project.path()).await;
    session
        .agent_knowledge("t1", Some("the notes"), false)
        .unwrap()
        .expect("t1 is kept");
    let (id, kept) = (session.id().to_string(), Arc::downgrade(&session));
    drop(session);

    // The question is the user's own call.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    let shake = json!({"client": {"name": "test", "version": "0"},
                       "protocol": {"major": 0, "minor": 121}});
    rpc(&mut connection, "system.handshake", shake).await;
    let params = json!({"session_id": id, "agent_id": "t1", "question": "what?", "timeout_s": 600});
    let answer = tokio::spawn(rpc(&mut connection, "session.agent_ask", params));
    eventually("the question", || asked.load(Ordering::SeqCst) == 1).await;

    goes.take(&state, &id);
    let answer = tokio::time::timeout(Duration::from_secs(15), answer)
        .await
        .expect("the question ends with the session")
        .unwrap();
    match answer.outcome {
        Outcome::Result(result) => assert_eq!(result["outcome"], "cancelled", "{result}"),
        Outcome::Error(error) => panic!("{error:?}"),
    }
    eventually("the call given up", || given_up.load(Ordering::SeqCst) == 1).await;
    eventually("the session let go", || kept.upgrade().is_none()).await;
    if matches!(goes, Goes::Archived) {
        // Stopped by the archive alone, it comes back ready for work.
        state.unarchive(&id).unwrap();
        assert!(!state.session(&id).unwrap().is_stopped());
    }
}

#[tokio::test]
async fn archiving_a_session_ends_a_question_to_its_knowledge_agent() {
    gone_during_a_question(Goes::Archived).await;
}

#[tokio::test]
async fn deleting_a_session_ends_a_question_to_its_knowledge_agent() {
    gone_during_a_question(Goes::Deleted).await;
}

#[tokio::test]
async fn a_request_that_arrives_after_the_archive_or_delete_queues_no_card() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let dir = project.path().display().to_string();
    let (session, _) = state.create_session(&dir, None).unwrap();
    let (other, _) = state.create_session(&dir, None).unwrap();
    state.bridge_permission(&other, "task-1", 1, "write_file", "b.txt".into());
    state.archive(session.id()).unwrap();
    state.bridge_permission(&session, ROOT_AGENT, 1, "write_file", "b.txt".into());
    let (deleted, _) = state.create_session(&dir, None).unwrap();
    let _ = state.delete_session(deleted.id(), false);
    state.bridge_permission(&deleted, ROOT_AGENT, 1, "write_file", "b.txt".into());
    // Nor one of an earlier run of a session that is back.
    state.unarchive(session.id()).unwrap();
    state.bridge_permission(&session, ROOT_AGENT, 2, "write_file", "b.txt".into());
    // Only the card of the session that still runs.
    let cards = state.approvals().list();
    assert_eq!(cards.len(), 1);
    assert!(cards[0].summary.contains(other.id()));
    // It names the agent that asks, which may not be the session's main one.
    assert_eq!(cards[0].session_id.as_deref(), Some(other.id()));
    assert_eq!(cards[0].agent_id.as_deref(), Some("task-1"));
}

#[tokio::test]
async fn archiving_an_idle_session_records_no_stop() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    state.archive(&id).unwrap();
    assert!(!journalled(&state, &id, |event| matches!(
        event,
        SessionEvent::WorkStopped {} | SessionEvent::WorkResumed {}
    )));
}

/// A model for a root that hands its work to a subagent and ends its turn at once. The
/// subagent's first answer makes the tool calls `first`, if any; every other call of it is held
/// open.
struct Handover {
    url: String,
    /// The subagent's model calls so far, and how many of the held ones were given up.
    asked: Arc<AtomicUsize>,
    given_up: Arc<AtomicUsize>,
}

fn event_stream(delta: serde_json::Value) -> String {
    let chunk = serde_json::json!({"choices": [{"delta": delta}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

type Calls = Vec<(&'static str, serde_json::Value)>;

/// One answer that makes `calls`.
fn tool_calls(calls: &[(&str, serde_json::Value)]) -> String {
    let calls: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(index, (name, arguments))| {
            serde_json::json!({"index": index, "id": format!("call-{index}"),
                "function": {"name": name, "arguments": arguments.to_string()}})
        })
        .collect();
    event_stream(serde_json::json!({ "tool_calls": calls }))
}

async fn serve_a_handover(first: Calls) -> Handover {
    let (asked, given_up) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let (calls, ends) = (Arc::clone(&asked), Arc::clone(&given_up));
    let url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let (calls, ends, first) = (Arc::clone(&calls), Arc::clone(&ends), first.clone());
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let text = |message: Option<&serde_json::Value>| {
                    message
                        .and_then(|message| message["content"].as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                let answer = if text(messages.first()).starts_with("You are an Imperium subagent") {
                    let nth = calls.fetch_add(1, Ordering::SeqCst);
                    if nth == 0 && !first.is_empty() {
                        tool_calls(&first)
                    } else {
                        let _held = CountDrop(ends);
                        std::future::pending::<String>().await
                    }
                } else if text(messages.last()).contains("hand over") {
                    tool_calls(&[("spawn_agent", serde_json::json!({"brief": "sub work"}))])
                } else {
                    event_stream(serde_json::json!({"content": "done"}))
                };
                ([("content-type", "text/event-stream")], answer)
            }
        }),
    ))
    .await;
    Handover {
        url,
        asked,
        given_up,
    }
}

/// Whether the live session's history holds an event of `agent` that `wanted` picks.
fn seen(session: &Session, agent: &str, wanted: impl Fn(&SessionEvent) -> bool) -> bool {
    session
        .subscribe_with_history()
        .0
        .iter()
        .any(|event| event.agent_id == agent && wanted(&event.event))
}

/// A session whose root's turn has ended while its subagent `t1` is still at work.
async fn handed_over(state: &Arc<DaemonState>, project: &std::path::Path) -> Arc<Session> {
    let (session, _) = state
        .create_session(&project.display().to_string(), Some("live:m"))
        .unwrap();
    session.send("hand over".into()).unwrap();
    eventually("the root's turn ended", || {
        seen(&session, "root", |event| {
            matches!(event, SessionEvent::TurnCompleted { .. })
        })
    })
    .await;
    assert!(!seen(&session, "root", |event| matches!(
        event,
        SessionEvent::TaskFinished { .. }
    )));
    session
}

/// A session that is idle again after its subagent `t1` has finished.
async fn handed_over_to_the_end(
    state: &Arc<DaemonState>,
    project: &std::path::Path,
) -> Arc<Session> {
    let (session, _) = state
        .create_session(&project.display().to_string(), Some("live:m"))
        .unwrap();
    session.send("hand over".into()).unwrap();
    eventually("the root's turn and the subagent's ended", || {
        seen(&session, "root", |event| {
            matches!(event, SessionEvent::TurnCompleted { .. })
        }) && seen(&session, "t1", |event| {
            matches!(event, SessionEvent::TaskFinished { ok: true, .. })
        })
    })
    .await;
    session
}

/// Unarchives the session and runs a turn in it to its end, so that whatever the archived run
/// had left to do had its chance; the subagent made no call since.
async fn no_call_after(state: &DaemonState, id: &str, model: &Handover, calls: usize) {
    state.unarchive(id).unwrap();
    let session = state.session(id).unwrap();
    assert!(!session.is_stopped());
    let mut events = session.subscribe();
    session.send("hello again".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !matches!(
            events.recv().await.unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ) {}
    })
    .await
    .expect("the unarchived session answers");
    assert_eq!(model.asked.load(Ordering::SeqCst), calls);
}

#[tokio::test]
async fn archiving_gives_up_the_model_call_of_a_subagent_that_outlived_its_parents_turn() {
    let model = serve_a_handover(Vec::new()).await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &live(&model.url));
    let session = handed_over(&state, project.path()).await;
    let id = session.id().to_string();
    eventually("the subagent's call", || {
        model.asked.load(Ordering::SeqCst) == 1
    })
    .await;
    // The list shows that the session is not done.
    assert_eq!(session.status().0, SessionStatus::Working);
    drop(session);

    state.archive(&id).unwrap();
    eventually("the call given up", || {
        model.given_up.load(Ordering::SeqCst) == 1
    })
    .await;
    no_call_after(&state, &id, &model, 1).await;
}

#[tokio::test]
async fn stopping_gives_up_the_model_call_of_a_subagent_that_outlived_its_parents_turn() {
    let model = serve_a_handover(Vec::new()).await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &live(&model.url));
    let session = handed_over(&state, project.path()).await;
    eventually("the subagent's call", || {
        model.asked.load(Ordering::SeqCst) == 1
    })
    .await;

    session.stop();
    eventually("the call given up", || {
        model.given_up.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(session.status().0, SessionStatus::Paused);
    // Archived while stopped and unarchived, it is as the user left it, and nothing goes on.
    let id = session.id().to_string();
    drop(session);
    state.archive(&id).unwrap();
    state.unarchive(&id).unwrap();
    assert!(state.session(&id).unwrap().is_stopped());
    assert_eq!(model.asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn archiving_takes_back_the_request_of_a_subagent_that_outlived_its_parents_turn() {
    let write = serde_json::json!({"path": "b.txt", "content": "x"});
    let model = serve_a_handover(vec![("write_file", write)]).await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &live(&model.url));
    let session = handed_over(&state, project.path()).await;
    let id = session.id().to_string();
    eventually("the subagent's request", || session.is_asking()).await;
    assert_eq!(session.status().0, SessionStatus::NeedsAttention);
    drop(session);

    state.archive(&id).unwrap();
    eventually("the request taken back", || {
        journalled(&state, &id, |event| {
            matches!(event, SessionEvent::PermissionWithdrawn { .. })
        })
    })
    .await;
    no_call_after(&state, &id, &model, 1).await;
    assert!(!project.path().join("b.txt").exists());
}

/// A subagent whose one answer runs a long command, then writes `b.txt`, then starts another
/// command. The write would follow the first command at once.
async fn serve_a_command_then_more() -> Handover {
    let command = if cfg!(windows) {
        "ping -n 60 127.0.0.1"
    } else {
        "sleep 60"
    };
    serve_a_handover(vec![
        ("run_command", serde_json::json!({ "command": command })),
        (
            "write_file",
            serde_json::json!({"path": "b.txt", "content": "x"}),
        ),
        (
            "run_command",
            serde_json::json!({"command": "echo x > c.txt", "background": true}),
        ),
    ])
    .await
}

/// The session of [`handed_over`] in full mode, once its subagent's command runs.
async fn running_a_command(
    model: &Handover,
    home: &std::path::Path,
    project: &std::path::Path,
) -> (Arc<DaemonState>, Arc<Session>) {
    let extra = live(&model.url).replace("\"ask\"", "\"full\"");
    let state = daemon(home, &extra);
    let session = handed_over(&state, project).await;
    eventually("the subagent's command", || {
        seen(&session, "t1", |event| {
            matches!(event, SessionEvent::ToolStarted { .. })
        })
    })
    .await;
    (state, session)
}

/// Follows the subagent's events until its first call ended, then runs a turn of another session
/// to its end, which gives a call that wrongly follows its chance; none did.
async fn nothing_follows_the_first_call(
    state: &Arc<DaemonState>,
    mut events: tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
    project: &std::path::Path,
) {
    let mut after = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let event = events.recv().await.expect("the first call ends");
            if event.agent_id == "t1" && matches!(event.event, SessionEvent::ToolFinished { .. }) {
                return;
            }
        }
    })
    .await
    .expect("the command is ended");
    let elsewhere = tempfile::tempdir().unwrap();
    let (other, _) = state
        .create_session(&elsewhere.path().display().to_string(), Some("live:m"))
        .unwrap();
    other.send("hello".into()).unwrap();
    eventually("another session's turn", || {
        seen(&other, "root", |event| {
            matches!(event, SessionEvent::TurnCompleted { .. })
        })
    })
    .await;
    while let Ok(event) = events.try_recv() {
        after.push(event);
    }
    assert!(
        !after.iter().any(|event| matches!(
            event.event,
            SessionEvent::ToolStarted { .. } | SessionEvent::ToolFinished { .. }
        )),
        "{after:?}"
    );
    assert!(!project.join("b.txt").exists());
    assert!(!project.join("c.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_ends_a_subagents_command_and_the_calls_after_it_never_run() {
    let model = serve_a_command_then_more().await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (state, session) = running_a_command(&model, home.path(), project.path()).await;
    let (id, events) = (session.id().to_string(), session.subscribe());
    drop(session);

    state.archive(&id).unwrap();
    assert!(journalled(&state, &id, |event| matches!(
        event,
        SessionEvent::WorkStopped {}
    )));
    nothing_follows_the_first_call(&state, events, project.path()).await;
    no_call_after(&state, &id, &model, 1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deleting_ends_a_subagents_command_and_the_calls_after_it_never_run() {
    let model = serve_a_command_then_more().await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (state, session) = running_a_command(&model, home.path(), project.path()).await;
    let (id, events) = (session.id().to_string(), session.subscribe());
    drop(session);

    // Whether every file could go at once is not what this is about.
    let _ = state.delete_session(&id, false);
    assert!(state.session(&id).is_none());
    nothing_follows_the_first_call(&state, events, project.path()).await;
    assert_eq!(model.asked.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn deleting_gives_up_the_model_call_of_a_subagent_that_outlived_its_parents_turn() {
    let model = serve_a_handover(Vec::new()).await;
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &live(&model.url));
    let session = handed_over(&state, project.path()).await;
    let id = session.id().to_string();
    drop(session);
    eventually("the subagent's call", || {
        model.asked.load(Ordering::SeqCst) == 1
    })
    .await;

    // Whether every file could go at once is not what this is about.
    let _ = state.delete_session(&id, false);
    assert!(state.session(&id).is_none());
    eventually("the call given up", || {
        model.given_up.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(model.asked.load(Ordering::SeqCst), 1);
}
