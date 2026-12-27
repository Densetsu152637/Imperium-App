//! A stop reaches a subagent that is to run on a pool worker while its project is still on the
//! way there.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::{
    ChatClients, Endpoint, PlaceAsk, Placed, PoolPlacer, RemoteAsk, RemoteFuture, RemoteOffer,
    RemoteTask,
};
use imperium_tools::Workspace;

#[derive(Default)]
struct Sending {
    begun: AtomicBool,
    dropped: AtomicBool,
}

struct Dropped(Arc<Sending>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.dropped.store(true, Ordering::SeqCst);
    }
}

struct Pool(Arc<Sending>);

impl PoolPlacer for Pool {
    fn place(&self, _ask: &PlaceAsk<'_>) -> Option<Result<Placed, String>> {
        Some(Ok(Placed {
            id: "w".into(),
            name: "w".into(),
            counts_as_local: true,
        }))
    }

    fn offer(&self, _ask: RemoteAsk) -> RemoteFuture<'_, Result<Box<dyn RemoteOffer>, String>> {
        let offer: Box<dyn RemoteOffer> = Box::new(Offer(Arc::clone(&self.0)));
        Box::pin(async move { Ok(offer) })
    }
}

/// Allowed already; its upload never ends.
struct Offer(Arc<Sending>);

impl RemoteOffer for Offer {
    fn sent(&self) -> &[String] {
        &[]
    }

    fn left_out(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn approved(&self) -> bool {
        true
    }

    fn start(
        self: Box<Self>,
        _prompt: String,
    ) -> RemoteFuture<'static, Result<Box<dyn RemoteTask>, String>> {
        let guard = Dropped(Arc::clone(&self.0));
        Box::pin(async move {
            guard.0.begun.store(true, Ordering::SeqCst);
            std::future::pending().await
        })
    }
}

/// The parent's model is local, as a pool task's must be: its calls go to the fake server.
#[derive(Debug)]
struct Loaded(String);

impl LocalModels for Loaded {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.0.clone(), Some(0), None, ())) })
    }
}

async fn until(flag: &AtomicBool) {
    let wait = async {
        while !flag.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("within 10 s");
}

#[tokio::test]
async fn a_stop_drops_a_project_that_is_still_being_sent() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|_body: axum::Json<serde_json::Value>| async {
            let call = serde_json::json!([{"index":0,"id":"a","function":{"name":"spawn_agent",
                "arguments":r#"{"brief":"read","run_there":true,"machine":"w"}"#}}]);
            let chunk = serde_json::json!({"choices":[{"delta":{"tool_calls":call}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempfile::tempdir().unwrap();
    let sending = Arc::new(Sending::default());
    let mut clients = ChatClients::default();
    clients.set_placer(Arc::new(Pool(Arc::clone(&sending))));
    let local: Arc<dyn LocalModels> = Arc::new(Loaded(base_url.clone()));
    let session = Session::spawn(SessionConfig {
        local: Some(local),
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint: Endpoint {
                base_url,
                api_key: None,
            },
            model: "model".into(),
            local: true,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
            pricing: None,
        }),
        clients,
        max_steps: 3,
        ..common::session_config(
            "test".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".journal/test.jsonl"),
        )
    })
    .unwrap();
    session.send("delegate".into()).unwrap();
    until(&sending.begun).await;
    session.stop();
    until(&sending.dropped).await;
}
