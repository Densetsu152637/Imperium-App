//! A message taken for a turn that has to wait is still a queued one: a restart keeps it and the
//! user can take it back.

mod common;

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::{AcquireFuture, Availability, Load, LoadView, LocalModels};
use imperium_engine::{
    QueueError, QueueStore, ResolvedModel, Session, SessionConfig, SessionOptions, TurnTicket,
    UnattendedTurns,
};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, QueuedMessage, SessionEvent};
use imperium_tools::Workspace;
use tokio::sync::broadcast::Receiver;

#[derive(Debug)]
struct Busy;

impl LoadView for Busy {
    fn level(&self) -> Load {
        Load::Busy
    }
}

/// A gate whose lane never comes free.
struct Never;

impl UnattendedTurns for Never {
    fn load(&self) -> Arc<dyn LoadView> {
        Arc::new(Busy)
    }

    fn admit(
        &self,
        _lane: imperium_api::Lane,
        _slots: u32,
    ) -> Pin<Box<dyn std::future::Future<Output = Option<TurnTicket>> + Send>> {
        Box::pin(std::future::pending())
    }
}

/// The local runtime. Only a session with one waits for a lane; no turn gets as far as a model.
#[derive(Debug)]
struct Loaded;

impl LocalModels for Loaded {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(std::future::pending())
    }
}

fn config(dir: &std::path::Path) -> SessionConfig {
    common::session_config(
        "held-1".into(),
        Workspace::new(dir).unwrap(),
        dir.join(".journal.jsonl"),
    )
}

/// A session on a local model whose unattended turn waits for its lane.
fn waiting(dir: &std::path::Path) -> Session {
    waiting_with(dir, SessionOptions::default())
}

fn waiting_with(dir: &std::path::Path, options: SessionOptions) -> Session {
    let config = SessionConfig {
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
        local: Some(Arc::new(Loaded)),
        ..config(dir)
    };
    let session = Session::spawn_with(config, options).unwrap();
    session.set_unattended_turns(Arc::new(Never));
    session
}

/// The id of the first message the queue announces.
async fn announced(events: &mut Receiver<AgentEvent>) -> String {
    let queued = async {
        loop {
            if let SessionEvent::QueueChanged { messages } = events.recv().await.unwrap().event
                && let Some(message) = messages.first()
            {
                break message.id.clone();
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), queued)
        .await
        .expect("a turn that waits announces its message")
}

#[tokio::test]
async fn a_message_waiting_for_its_turn_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let session = waiting(dir.path());
    let mut events = session.subscribe();
    session.send_unattended("review the notes".into()).unwrap();
    let id = announced(&mut events).await;
    assert_eq!(session.queue(None).unwrap()[0].id, id);
    session.close_journal();
    drop(session);

    let resumed = Session::spawn(SessionConfig {
        resume: true,
        ..config(dir.path())
    })
    .unwrap();
    let queue = resumed.queue(None).unwrap();
    assert_eq!(queue.len(), 1, "{queue:?}");
    assert_eq!(queue[0].text, "review the notes");
}

#[tokio::test]
async fn a_message_waiting_for_its_turn_can_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let session = waiting(dir.path());
    let mut events = session.subscribe();
    session.send_unattended("review the notes".into()).unwrap();
    let id = announced(&mut events).await;
    assert!(matches!(
        session.edit_queued(None, &id, "other".into()),
        Err(QueueError::Starting(_))
    ));
    session.remove_queued(None, &id).unwrap();
    let ended = async {
        while session.turn_message().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ended)
        .await
        .expect("the preparation ends");
    assert!(session.queue(None).unwrap().is_empty());
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event.event, SessionEvent::TurnStarted { .. }),
            "a removed message started a turn"
        );
    }
}

/// What the durable queue last held.
#[derive(Debug, Default)]
struct Stored(Mutex<Vec<QueuedMessage>>);

impl QueueStore for Stored {
    fn restore(&self, journalled: Vec<QueuedMessage>) -> Vec<QueuedMessage> {
        journalled
    }

    fn keep(&self, queued: &[QueuedMessage]) {
        *self.0.lock().unwrap() = queued.to_vec();
    }
}

#[tokio::test]
async fn a_durable_queue_holds_a_message_popped_for_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let stored = Arc::new(Stored::default());
    let session = waiting_with(
        dir.path(),
        SessionOptions {
            queue_store: Some(Arc::clone(&stored) as Arc<dyn QueueStore>),
            ..Default::default()
        },
    );
    let texts = || -> Vec<String> {
        let kept = stored.0.lock().unwrap();
        kept.iter().map(|message| message.text.clone()).collect()
    };
    let until = |wanted: &'static [&'static str]| async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            while texts() != wanted {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the store holds what waits");
    };
    session.send_unattended("first".into()).unwrap();
    until(&["first"]).await;
    session.send_unattended("second".into()).unwrap();
    until(&["first", "second"]).await;
    // The first is given up: the second is popped and waits for its lane, still stored.
    let _ = session
        .cancel_turn(imperium_protocol::session::StopCause::User)
        .await;
    until(&["second"]).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(texts(), ["second"]);
}
