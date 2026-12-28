//! A turn nobody waits for gives way to the machine's load, until the user comes to wait for it.

mod common;

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use imperium_api::{
    AcquireFuture, Availability, Load, LoadView, LocalLease, LocalModels, LocalPresence,
};
use imperium_engine::{ResolvedModel, Session, SessionConfig, TurnTicket, UnattendedTurns};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, PauseCause, SendMode, SessionEvent, TurnPriority};
use imperium_tools::Workspace;

#[derive(Debug)]
struct Busy;

impl LoadView for Busy {
    fn level(&self) -> Load {
        Load::Busy
    }
}

struct Host;

impl UnattendedTurns for Host {
    fn load(&self) -> Arc<dyn LoadView> {
        Arc::new(Busy)
    }

    fn admit(
        &self,
        _lane: imperium_api::Lane,
        _slots: u32,
    ) -> Pin<Box<dyn std::future::Future<Output = Option<TurnTicket>> + Send>> {
        Box::pin(async { Some(Box::new(()) as TurnTicket) })
    }
}

fn start(dir: &std::path::Path) -> Session {
    start_with(dir, None)
}

/// A runtime that has the model. Only its turns have a local slot to be admitted to; its
/// server is the same address where nothing answers.
#[derive(Debug)]
struct Unanswering;

impl LocalModels for Unanswering {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async {
            Ok(LocalLease::new(
                "http://127.0.0.1:1/v1".into(),
                Some(0),
                None,
                (),
            ))
        })
    }

    fn attach(&self, _model: &str, _holder: &str) -> LocalPresence {
        LocalPresence::new(())
    }
}

fn start_with(dir: &std::path::Path, local: Option<Arc<dyn LocalModels>>) -> Session {
    // Nothing answers at the endpoint: the turn waits before its first call.
    Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "llamacpp:q".into(),
            endpoint: Endpoint {
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key: None,
            },
            model: "q".into(),
            pricing: None,
            local: true,
            context_window: None,
            kind: "llamacpp".into(),
            reasoning: None,
        }),
        local,
        ..common::session_config(
            "unattended-1".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".journal.jsonl"),
        )
    })
    .unwrap()
}

#[tokio::test]
async fn a_user_message_raises_a_paused_unattended_turn() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path());
    session.set_unattended_turns(Arc::new(Host));
    let mut events = session.subscribe();
    session.send_unattended("review the notes".into()).unwrap();

    let paused = async {
        loop {
            let event = events.recv().await.unwrap();
            if let SessionEvent::Paused { cause, .. } = event.event {
                break cause;
            }
        }
    };
    let cause = tokio::time::timeout(Duration::from_secs(10), paused)
        .await
        .expect("the unattended turn gives way");
    assert_eq!(cause, PauseCause::Load);
    assert_eq!(session.turn_priority(), TurnPriority::Unattended);

    session
        .send_message("are you there?".into(), SendMode::Queue, None)
        .unwrap();
    let resumed =
        async { while !matches!(events.recv().await.unwrap().event, SessionEvent::Resumed {}) {} };
    tokio::time::timeout(Duration::from_secs(10), resumed)
        .await
        .expect("the user's message ends the wait");
    assert_eq!(session.turn_priority(), TurnPriority::User);
}

/// The first of the turn pausing for load (`true`) or failing at the dead endpoint (`false`).
async fn pauses(events: &mut tokio::sync::broadcast::Receiver<AgentEvent>) -> bool {
    let first = async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::Paused {
                    cause: PauseCause::Load,
                    ..
                } => break true,
                SessionEvent::TurnFailed { .. } => break false,
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), first)
        .await
        .expect("the turn pauses or ends")
}

#[tokio::test]
async fn a_user_turn_does_not_give_way() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path());
    session.set_unattended_turns(Arc::new(Host));
    let mut events = session.subscribe();
    session.send("hello".into()).unwrap();
    assert!(!pauses(&mut events).await);
}

#[tokio::test]
async fn every_turn_of_a_scheduled_session_is_unattended() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path());
    session.set_unattended_turns(Arc::new(Host));
    session.set_always_unattended();
    let mut events = session.subscribe();
    session.send("the scheduled prompt".into()).unwrap();
    assert!(pauses(&mut events).await);
}

/// A gate that admits at once and counts the permits still held.
#[derive(Default)]
struct Counting {
    held: Arc<AtomicUsize>,
    taken: Arc<AtomicUsize>,
}

struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl UnattendedTurns for Counting {
    fn load(&self) -> Arc<dyn LoadView> {
        Arc::new(Busy)
    }

    fn admit(
        &self,
        _lane: imperium_api::Lane,
        _slots: u32,
    ) -> Pin<Box<dyn std::future::Future<Output = Option<TurnTicket>> + Send>> {
        self.taken.fetch_add(1, Ordering::SeqCst);
        self.held.fetch_add(1, Ordering::SeqCst);
        let held = Held(Arc::clone(&self.held));
        Box::pin(async move { Some(Box::new(held) as TurnTicket) })
    }
}

async fn released(gate: &Counting) {
    let wait = async {
        while gate.taken.load(Ordering::SeqCst) == 0 || gate.held.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), wait)
        .await
        .expect("the permit is released");
}

#[tokio::test]
async fn a_failed_turn_releases_its_permit() {
    let dir = tempfile::tempdir().unwrap();
    let session = start_with(dir.path(), Some(Arc::new(Unanswering)));
    let gate = Arc::new(Counting::default());
    session.set_unattended_turns(Arc::clone(&gate) as Arc<dyn UnattendedTurns>);
    session.set_always_unattended();
    // Run now, so the turn reaches the dead endpoint instead of waiting out the load.
    session.run_now().release();
    session.send("the scheduled prompt".into()).unwrap();
    released(&gate).await;
}

#[tokio::test]
async fn a_stopped_turn_releases_its_permit() {
    let dir = tempfile::tempdir().unwrap();
    let session = start_with(dir.path(), Some(Arc::new(Unanswering)));
    let gate = Arc::new(Counting::default());
    session.set_unattended_turns(Arc::clone(&gate) as Arc<dyn UnattendedTurns>);
    session.set_always_unattended();
    let mut events = session.subscribe();
    session.send("the scheduled prompt".into()).unwrap();
    // It holds its permit while it waits out the load.
    assert!(pauses(&mut events).await);
    assert_eq!(gate.held.load(Ordering::SeqCst), 1);
    assert!(
        session
            .cancel_turn(imperium_protocol::session::StopCause::User)
            .await
            .unwrap()
    );
    released(&gate).await;
}

/// A workflow's root only runs the program: a permit it kept while joining its agents would be
/// one they could never get on a model with one slot.
#[tokio::test]
async fn a_workflow_runs_root_takes_no_place_on_its_local_model() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path());
    let gate = Arc::new(Counting::default());
    session.set_unattended_turns(Arc::clone(&gate) as Arc<dyn UnattendedTurns>);
    session.set_always_unattended();
    session.set_workflow_guard(Arc::new(imperium_engine::WorkflowGuard::new(
        "w".into(),
        false,
        2,
        4,
        1_000_000,
        Duration::from_secs(600),
        Box::new(|_| {}),
    )));
    let mut events = session.subscribe();
    session.run_now().release();
    session.send("the scheduled prompt".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
                _ => {}
            }
        }
    })
    .await
    .expect("the root's turn ends");
    assert_eq!(gate.taken.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_message_from_another_sender_runs_unattended_and_stays_pending_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path());
    session.set_unattended_turns(Arc::new(Host));
    let mut events = session.subscribe();
    session
        .send_from("m".into(), "tick".into(), "schedule".into())
        .unwrap();
    assert!(pauses(&mut events).await);
    assert_eq!(session.turn_priority(), TurnPriority::Unattended);
    assert!(session.message_pending("m"));
}

#[tokio::test]
async fn a_workflow_root_takes_no_place_for_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let session = start(dir.path());
    let gate = Arc::new(Counting::default());
    session.set_unattended_turns(Arc::clone(&gate) as Arc<dyn UnattendedTurns>);
    session.set_always_unattended();
    session.run_now().release();
    let guard = Arc::new(imperium_engine::WorkflowGuard::new(
        "std:x".into(),
        false,
        1,
        1,
        1_000_000,
        Duration::from_secs(60),
        Box::new(|_| {}),
    ));
    guard.start();
    session.set_workflow_guard(guard);
    let mut events = session.subscribe();
    session.send("the run's arguments".into()).unwrap();
    assert!(!pauses(&mut events).await);
    assert_eq!(gate.taken.load(Ordering::SeqCst), 0);
}
