//! A server that refuses a request's reasoning effort gets the request again without it, so a
//! model that takes none is called all the same.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_api::{ChatMessage, Effort};
use imperium_models::{
    ChatClient, ChatRequest, Endpoint, ModelError, OpenAiCompatible, RequestSeam, SeamCompletion,
};
use serde_json::{Value, json};

const UNSUPPORTED: &str = r#"{"error":{"message":"Unsupported parameter: 'reasoning_effort' is not supported with this model.","param":"reasoning_effort"}}"#;

/// A server that answers `refusal` to a request with one of the efforts `refused`, and `always`
/// (when set) to every request.
async fn serve(
    refused: &'static [&'static str],
    refusal: (StatusCode, &'static str),
    always: Option<(StatusCode, &'static str)>,
) -> (OpenAiCompatible, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let kept = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let kept = Arc::clone(&kept);
            async move {
                let effort = body["reasoning_effort"].as_str().map(str::to_owned);
                kept.lock().unwrap().push(body);
                if let Some(always) = always {
                    return always.into_response();
                }
                if effort.is_some_and(|effort| refused.contains(&effort.as_str())) {
                    return refusal.into_response();
                }
                let reply =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                ([("content-type", "text/event-stream")], reply).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let endpoint = Endpoint {
        base_url,
        api_key: None,
    };
    (
        OpenAiCompatible::new(reqwest::Client::new(), endpoint),
        bodies,
    )
}

async fn ask(client: &OpenAiCompatible, effort: Effort) -> Result<SeamCompletion, ModelError> {
    let messages = [ChatMessage::user("hi")];
    let request = ChatRequest {
        model: "m",
        messages: &messages,
        tools: &[],
        slot: None,
        max_tokens: None,
        effort: Some(effort),
    };
    client
        .stream_seam(request, &RequestSeam::default(), &mut |_| {})
        .await
}

fn efforts(bodies: &Mutex<Vec<Value>>) -> Vec<Value> {
    let bodies = bodies.lock().unwrap();
    bodies
        .iter()
        .map(|body| body["reasoning_effort"].clone())
        .collect()
}

#[tokio::test]
async fn a_refused_effort_is_left_out_and_not_sent_to_that_model_again() {
    let (client, bodies) = serve(&["medium"], (StatusCode::BAD_REQUEST, UNSUPPORTED), None).await;
    for _ in 0..2 {
        let sent = ask(&client, Effort::Medium).await.unwrap();
        assert_eq!(sent.completion.text, "ok");
        assert_eq!(sent.effort, None);
        assert!(sent.effort_fitted, "it was not sent as asked");
    }
    // Only the refused level is left out.
    let sent = ask(&client, Effort::Low).await.unwrap();
    assert_eq!(sent.effort.as_deref(), Some("low"));
    assert!(!sent.effort_fitted);
    assert_eq!(
        efforts(&bodies),
        [json!("medium"), Value::Null, Value::Null, json!("low")]
    );
}

#[tokio::test]
async fn another_error_is_reported_and_the_effort_is_kept() {
    let (client, bodies) = serve(
        &["medium"],
        (StatusCode::BAD_REQUEST, "messages: at least one is needed"),
        None,
    )
    .await;
    for _ in 0..2 {
        let error = ask(&client, Effort::Medium).await.unwrap_err();
        assert!(matches!(error, ModelError::Status { status: 400, .. }));
    }
    assert_eq!(efforts(&bodies), [json!("medium"), json!("medium")]);
}

#[tokio::test]
async fn a_request_refused_without_its_effort_too_fails_and_teaches_nothing() {
    let refusal = (StatusCode::BAD_REQUEST, "reasoning models are not enabled");
    let (client, bodies) = serve(&[], refusal, Some(refusal)).await;
    for _ in 0..2 {
        ask(&client, Effort::High).await.unwrap_err();
    }
    let high = json!("high");
    assert_eq!(
        efforts(&bodies),
        [high.clone(), Value::Null, high, Value::Null]
    );
}
