//! Give a leased server's inference errors back to the local runtime.

use std::fmt;
use std::sync::Arc;

use imperium_api::LocalFailureReporter;
use imperium_models::{
    ChatClient, ChatFuture, ChatRequest, ModelError, RawRequest, RequestSeam, SeamFuture,
    SeamSupport, StreamDelta, Tokenizer,
};

pub(super) fn observe(
    client: Arc<dyn ChatClient>,
    reporter: Option<LocalFailureReporter>,
) -> Arc<dyn ChatClient> {
    match reporter {
        Some(report) => Arc::new(ObservedClient { client, report }),
        None => client,
    }
}

struct ObservedClient {
    client: Arc<dyn ChatClient>,
    report: LocalFailureReporter,
}

impl fmt::Debug for ObservedClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObservedClient").finish_non_exhaustive()
    }
}

impl ObservedClient {
    fn failure(&self, error: ModelError) -> ModelError {
        let detail = match &error {
            ModelError::Status {
                status: 500..=599,
                body,
                ..
            } => body.as_str(),
            ModelError::Stream(failure) => failure.diagnostic(),
            _ => return error,
        };
        match (self.report)(detail) {
            Some(recovery) => ModelError::NoAnswer(recovery),
            None => error,
        }
    }
}

impl ChatClient for ObservedClient {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            self.client
                .stream(request, on_text)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            self.client
                .stream_deltas(request, on_delta)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            self.client
                .stream_seam(request, seam, on_delta)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn stream_raw<'a>(
        &'a self,
        request: RawRequest<'a>,
        seam: &'a RequestSeam,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            self.client
                .stream_raw(request, seam, on_text)
                .await
                .map_err(|error| self.failure(error))
        })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        self.client.tokenizer()
    }

    fn seam_support(&self) -> SeamSupport {
        self.client.seam_support()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_models::{Endpoint, LlamaCpp};

    #[tokio::test]
    async fn chat_and_raw_stream_errors_reach_the_leased_reporter() {
        let app = axum::Router::new()
            .route("/health", axum::routing::get(|| async { "healthy" }))
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async {
                    concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"begin\"}}]}\n\n",
                        "data: {\"choices\":\"wrong type\",\"error\":{\"message\":\"VK_ERROR_DEVICE_LOST synthetic private diagnostic\"}}\n\n"
                    )
                }),
            )
            .route(
                "/v1/completions",
                axum::routing::post(|| async {
                    concat!(
                        "data: {\"choices\":[{\"text\":\"begin\"}]}\n\n",
                        "data: {\"usage\":7,\"error\":{\"message\":\"VK_ERROR_DEVICE_LOST synthetic private diagnostic\"}}\n\n"
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint {
            base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
            api_key: None,
        };
        let served = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = observe(
            Arc::new(LlamaCpp::new(reqwest::Client::new(), endpoint)),
            Some(Arc::new(|detail| {
                assert_eq!(detail, "VK_ERROR_DEVICE_LOST synthetic private diagnostic");
                Some("Use Test after restoring the graphics device.".to_owned())
            })),
        );
        let mut chat_text = String::new();
        let chat = client
            .stream(
                ChatRequest {
                    model: "fake",
                    messages: &[],
                    tools: &[],
                    slot: None,
                    max_tokens: None,
                    effort: None,
                },
                &mut |text| chat_text.push_str(text),
            )
            .await
            .unwrap_err();
        assert_eq!(chat_text, "begin");
        let mut raw_text = String::new();
        let raw = client
            .stream_raw(
                RawRequest {
                    model: "fake",
                    prompt: "test",
                    max_tokens: None,
                    slot: None,
                },
                &RequestSeam::default(),
                &mut |text| raw_text.push_str(text),
            )
            .await
            .unwrap_err();
        assert_eq!(raw_text, "begin");
        for error in [chat, raw] {
            assert!(!format!("{error:?} {error}").contains("synthetic private diagnostic"));
            assert!(matches!(error, ModelError::NoAnswer(message) if message.contains("Use Test")));
        }
        served.abort();
    }
}
