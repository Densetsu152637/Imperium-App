//! `POST <base>/embeddings` on an OpenAI-compatible endpoint.

use std::time::Duration;

use serde::Deserialize;

use crate::chat::Endpoint;

/// The vectors of one batch, in the order of the reply's indices, and the tokens it used.
#[derive(Debug, Clone, PartialEq)]
pub struct Embeddings {
    pub vectors: Vec<Vec<f32>>,
    pub prompt_tokens: u64,
}

/// Embeds `texts` with `model`. No redirect is followed. Errors never hold the key or the URL.
pub async fn embed(
    endpoint: &Endpoint,
    model: &str,
    texts: &[String],
    timeout: Duration,
) -> Result<Embeddings, String> {
    #[derive(Deserialize)]
    struct Item {
        index: Option<usize>,
        embedding: Vec<f32>,
    }
    #[derive(Deserialize)]
    struct Used {
        prompt_tokens: Option<u64>,
    }
    #[derive(Deserialize)]
    struct Reply {
        data: Vec<Item>,
        usage: Option<Used>,
    }
    let base = endpoint.base_url.trim_end_matches('/');
    let mut request = crate::client::client_without_redirects(&endpoint.base_url)
        .post(format!("{base}/embeddings"))
        .timeout(timeout)
        .json(&serde_json::json!({"model": model, "input": texts}));
    if let Some(key) = &endpoint.api_key {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .await
        .map_err(|error| error.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!(
            "the embedding endpoint answered {}",
            response.status()
        ));
    }
    let mut reply: Reply = response
        .json()
        .await
        .map_err(|error| error.without_url().to_string())?;
    reply
        .data
        .sort_by_key(|item| item.index.unwrap_or(usize::MAX));
    Ok(Embeddings {
        prompt_tokens: reply.usage.and_then(|u| u.prompt_tokens).unwrap_or(0),
        vectors: reply.data.into_iter().map(|item| item.embedding).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn results_follow_the_reply_index_and_a_failure_status_is_an_error() {
        let app = axum::Router::new().route(
            "/v1/embeddings",
            axum::routing::post(|| async {
                axum::Json(serde_json::json!({"data": [
                    {"index": 1, "embedding": [0.0, 1.0]},
                    {"index": 0, "embedding": [1.0, 0.0]},
                ]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let at = |base: String| Endpoint {
            base_url: base,
            api_key: None,
        };
        let texts = ["a".to_owned(), "b".to_owned()];
        let timeout = Duration::from_secs(5);
        let got = embed(&at(format!("{root}/v1")), "m", &texts, timeout)
            .await
            .unwrap();
        assert_eq!(got.vectors, [vec![1.0, 0.0], vec![0.0, 1.0]]);
        let failed = embed(&at(format!("{root}/none")), "m", &texts, timeout).await;
        assert!(failed.unwrap_err().contains("404"));
    }
}
