//! `media_video` against a fake ComfyUI.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use imperium_api::{ToolContext, ToolEvent, ToolProvider};
use imperium_media::{Media, MediaTools, Video};
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake";

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// A ComfyUI that takes an upload and a prompt, and answers history as unfinished once
/// before `finished`.
async fn comfy(finished: Value) -> String {
    let polls = Arc::new(AtomicUsize::new(0));
    serve(
        Router::new()
            .route(
                "/upload/image",
                post(|| async { axum::Json(json!({"name": "start.png", "subfolder": ""})) }),
            )
            .route(
                "/prompt",
                post(|| async { axum::Json(json!({"prompt_id": "job"})) }),
            )
            .route(
                "/history/job",
                get(move || {
                    let answer = match polls.fetch_add(1, Ordering::SeqCst) {
                        0 => json!({}),
                        _ => json!({"job": finished.clone()}),
                    };
                    async move { axum::Json(answer) }
                }),
            )
            .route("/view", get(|| async { b"mp4 bytes".to_vec() })),
    )
    .await
}

async fn call(url: &str, root: &std::path::Path, arguments: Value) -> Result<String, String> {
    let workflow = root.join("workflow.json");
    std::fs::write(
        &workflow,
        r#"{"1": {"text": "{{prompt}}", "image": "{{image}}"}}"#,
    )
    .unwrap();
    let video = Video::load(Some(url), Some(&workflow), Some(&workflow), 1)
        .unwrap()
        .unwrap();
    let tools = MediaTools::new(Arc::new(Media {
        video: Some(video),
        ..Media::default()
    }));
    let arguments = arguments.to_string();
    let check = tools.check("media_video", &arguments)?;
    assert!(check.ask);
    assert!(check.summary.contains("127.0.0.1:"), "{}", check.summary);
    let emit = |event: ToolEvent| {
        assert!(matches!(event, ToolEvent::MediaCreated { ref kind, .. } if kind == "video"));
    };
    let context = ToolContext {
        root,
        emit: &emit,
        sampler: None,
    };
    let result = tools.call(&context, "media_video", &arguments);
    tokio::time::timeout(Duration::from_secs(30), result)
        .await
        .expect("the fake answers")
}

#[tokio::test]
async fn a_video_is_downloaded_with_its_provenance() {
    let url = comfy(json!({"outputs": {"9": {"gifs": [{"filename": "out.mp4"}]}}})).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("start.png"), PNG).unwrap();
    let arguments = json!({"prompt": "waves", "image": "start.png", "name": "waves"});
    let saved = call(&url, dir.path(), arguments).await.unwrap();
    let path = saved.strip_prefix("saved ").unwrap();
    assert!(
        path.starts_with("media/waves-") && path.ends_with(".mp4"),
        "{path}"
    );
    assert_eq!(std::fs::read(dir.path().join(path)).unwrap(), b"mp4 bytes");
    assert!(dir.path().join(format!("{path}.json")).is_file());
}

#[tokio::test]
async fn a_remote_error_is_the_tools_error() {
    let url = comfy(json!({"status": {"status_str": "error", "messages": [
        ["execution_error", {"exception_message": "out of memory"}]
    ]}}))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let error = call(&url, dir.path(), json!({"prompt": "waves"}))
        .await
        .unwrap_err();
    assert!(error.contains("out of memory"), "{error}");
}

#[tokio::test]
async fn images_that_are_not_project_images_are_refused() {
    let url = comfy(json!({})).await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.png"), PNG).unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("text.png"), "not an image").unwrap();
    let large = std::fs::File::create(dir.path().join("large.png")).unwrap();
    large.set_len(21 * 1024 * 1024).unwrap();
    let mut refused = vec![
        outside.path().join("secret.png").display().to_string(),
        "text.png".into(),
        "large.png".into(),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        refused.push("link/secret.png".into());
    }
    for image in refused {
        let arguments = json!({"prompt": "waves", "image": image});
        assert!(call(&url, dir.path(), arguments).await.is_err(), "{image}");
    }
}

#[test]
fn only_the_user_says_where_project_images_go() {
    for key in ["comfyui_url", "workflow", "image_workflow"] {
        let key = format!("media.video.{key}");
        assert!(imperium_policy::settings::user_only(&key), "{key}");
    }
}
