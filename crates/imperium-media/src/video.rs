//! Video through a ComfyUI workflow (`[media.video]`). An image to start from is read only
//! from inside the project, the download is capped, and a job that is given up (a timeout or
//! a stopped session) is taken out of ComfyUI's queue, best effort.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::{COMFY_POLL, MediaError, save, service_error};

/// The largest image sent to ComfyUI.
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// The largest video taken from ComfyUI.
const MAX_VIDEO_BYTES: usize = 512 * 1024 * 1024;
/// How long the requests that give a job up may take.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);
const PROMPT: &str = "{{prompt}}";

/// The configured video backend.
#[derive(Clone)]
pub struct Video {
    url: String,
    workflow: Option<String>,
    image_workflow: Option<String>,
    timeout: Duration,
}

// The URL may hold a password, and stays out of logs.
impl std::fmt::Debug for Video {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Video").finish_non_exhaustive()
    }
}

/// One video to make. [`VideoRequest::bounded`] makes the numbers safe.
#[derive(Debug, Clone, Copy)]
pub struct VideoRequest<'a> {
    pub prompt: &'a str,
    /// A project image to start from.
    pub image: Option<&'a str>,
    pub frames: u32,
    pub fps: u32,
    pub size: (u32, u32),
    pub name: Option<&'a str>,
}

impl<'a> VideoRequest<'a> {
    /// The request with the defaults filled in; refuses numbers out of range.
    pub fn bounded(
        prompt: &'a str,
        image: Option<&'a str>,
        (frames, fps): (Option<u32>, Option<u32>),
        (width, height): (Option<u32>, Option<u32>),
        name: Option<&'a str>,
    ) -> Result<Self, String> {
        let within = |what: &str, value: u32, low: u32, high: u32| {
            if (low..=high).contains(&value) {
                Ok(value)
            } else {
                Err(format!("{what} must be from {low} to {high}"))
            }
        };
        Ok(Self {
            prompt,
            image: image.filter(|path| !path.is_empty()),
            frames: within("frames", frames.unwrap_or(81), 1, 257)?,
            fps: within("fps", fps.unwrap_or(16), 1, 60)?,
            size: (
                within("width", width.unwrap_or(832), 64, 1920)?,
                within("height", height.unwrap_or(480), 64, 1920)?,
            ),
            name,
        })
    }
}

impl Video {
    /// Reads the workflows. `Ok(None)` when video is not configured; `Err` says why it is
    /// left out, naming the workflow file and never the URL (which may hold a password).
    pub fn load(
        url: Option<&str>,
        workflow: Option<&Path>,
        image_workflow: Option<&Path>,
        timeout_minutes: u32,
    ) -> Result<Option<Self>, String> {
        let Some(url) = url.filter(|url| !url.is_empty()) else {
            return Ok(None);
        };
        if workflow.is_none() && image_workflow.is_none() {
            return Ok(None);
        }
        let parsed = reqwest::Url::parse(url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
        if parsed.is_none() {
            return Err("media.video.comfyui_url is not an http or https URL".into());
        }
        let read = |path: Option<&Path>| -> Result<Option<String>, String> {
            let Some(path) = path else { return Ok(None) };
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if !text.contains(PROMPT) {
                return Err(format!("{}: the workflow has no {PROMPT}", path.display()));
            }
            Ok(Some(text))
        };
        Ok(Some(Self {
            url: url.trim_end_matches('/').to_string(),
            workflow: read(workflow)?,
            image_workflow: read(image_workflow)?,
            timeout: Duration::from_secs(u64::from(timeout_minutes.max(1)) * 60),
        }))
    }

    /// Whether the ComfyUI runs on this machine (127.0.0.0/8, `::1` or `localhost`).
    pub(crate) fn is_loopback(&self) -> bool {
        is_loopback(&self.url)
    }

    /// The ComfyUI host and port, for the approval summary.
    pub(crate) fn host(&self) -> String {
        match reqwest::Url::parse(&self.url) {
            Ok(url) => match (url.host_str(), url.port_or_known_default()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (host, _) => host.unwrap_or("?").to_string(),
            },
            Err(_) => "?".into(),
        }
    }

    /// Makes the video in `<root>/media/`; returns the saved path relative to `root`.
    pub(crate) async fn generate(
        &self,
        http: &reqwest::Client,
        root: &Path,
        request: VideoRequest<'_>,
    ) -> Result<String, MediaError> {
        let workflow = match request.image {
            Some(_) => &self.image_workflow,
            None => &self.workflow,
        }
        .as_ref()
        .ok_or(MediaError::NotConfigured(match request.image {
            Some(_) => "video from an image (media.video.image_workflow)",
            None => "video from text (media.video.workflow)",
        }))?;
        // Read and checked before anything is sent.
        let image = request
            .image
            .map(|path| project_image(root, path))
            .transpose()?;
        let job = self.job(http, workflow, &request, image);
        let (bytes, extension) = tokio::time::timeout(self.timeout, job)
            .await
            .map_err(|_| MediaError::Service("ComfyUI did not finish in time".into()))??;
        save(
            root,
            request.name.unwrap_or(request.prompt),
            extension,
            &bytes,
            json!({
                "kind": "video", "prompt": request.prompt, "model": "comfyui workflow",
                "image": request.image, "frames": request.frames, "fps": request.fps,
                "width": request.size.0, "height": request.size.1,
            }),
        )
    }

    async fn job(
        &self,
        http: &reqwest::Client,
        workflow: &str,
        request: &VideoRequest<'_>,
        image: Option<(Vec<u8>, &'static str)>,
    ) -> Result<(Vec<u8>, &'static str), MediaError> {
        let image = match image {
            Some((bytes, extension)) => Some(self.upload(http, bytes, extension).await?),
            None => None,
        };
        let graph = fill(workflow, request, image.as_deref())?;
        self.run(http, graph).await
    }

    async fn upload(
        &self,
        http: &reqwest::Client,
        bytes: Vec<u8>,
        extension: &str,
    ) -> Result<String, MediaError> {
        let name = format!("imperium-{}.{extension}", imperium_api::time::unix_ms());
        let part = reqwest::multipart::Part::bytes(bytes).file_name(name);
        let response = http
            .post(format!("{}/upload/image", self.url))
            .multipart(reqwest::multipart::Form::new().part("image", part))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(comfy_error)?;
        let body: Value = response.json().await.map_err(comfy_error)?;
        let name = body["name"]
            .as_str()
            .ok_or_else(|| MediaError::Service("ComfyUI did not take the image".into()))?;
        Ok(match body["subfolder"].as_str() {
            Some(folder) if !folder.is_empty() => format!("{folder}/{name}"),
            _ => name.to_string(),
        })
    }

    /// Queues the graph, waits for it and downloads the first video it made.
    async fn run(
        &self,
        http: &reqwest::Client,
        graph: Value,
    ) -> Result<(Vec<u8>, &'static str), MediaError> {
        let queued: Value = http
            .post(format!("{}/prompt", self.url))
            .json(&json!({"prompt": graph, "client_id": "imperium"}))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(comfy_error)?
            .json()
            .await
            .map_err(comfy_error)?;
        let id = queued["prompt_id"]
            .as_str()
            .ok_or_else(|| MediaError::Service("ComfyUI did not queue the workflow".into()))?;
        let mut guard = GiveUp {
            http: http.clone(),
            url: self.url.clone(),
            id: Some(id.to_string()),
        };
        let (file, extension) = loop {
            let history: Value = http
                .get(format!("{}/history/{id}", self.url))
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(comfy_error)?
                .json()
                .await
                .map_err(comfy_error)?;
            let entry = &history[id];
            if entry["status"]["status_str"] == "error" {
                guard.id = None;
                return Err(MediaError::Service(failure(&entry["status"])));
            }
            if let Some(found) = output(&entry["outputs"]) {
                guard.id = None;
                break found;
            }
            if entry["status"]["completed"] == true {
                guard.id = None;
                return Err(MediaError::Service("the workflow made no video".into()));
            }
            tokio::time::sleep(COMFY_POLL).await;
        };
        let query = [
            ("filename", file["filename"].as_str().unwrap_or_default()),
            ("subfolder", file["subfolder"].as_str().unwrap_or_default()),
            ("type", file["type"].as_str().unwrap_or("output")),
        ];
        let mut response = http
            .get(format!("{}/view", self.url))
            .query(&query)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(comfy_error)?;
        let too_large = || MediaError::Service("the video is too large to keep".into());
        if response
            .content_length()
            .is_some_and(|length| length > MAX_VIDEO_BYTES as u64)
        {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(comfy_error)? {
            if bytes.len() + chunk.len() > MAX_VIDEO_BYTES {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((bytes, extension))
    }
}

/// Service errors without the request URL, which may hold a password.
fn comfy_error(error: reqwest::Error) -> MediaError {
    service_error(error.without_url())
}

/// The workflow with its placeholders filled; text goes in JSON-escaped, and last, so a
/// placeholder inside it stays text.
fn fill(
    workflow: &str,
    request: &VideoRequest<'_>,
    image: Option<&str>,
) -> Result<Value, MediaError> {
    let seed = imperium_api::time::unix_secs() % 1_000_000_007;
    let numbers = [
        ("seed", seed),
        ("width", u64::from(request.size.0)),
        ("height", u64::from(request.size.1)),
        ("frames", u64::from(request.frames)),
        ("fps", u64::from(request.fps)),
    ];
    let mut filled = workflow.to_string();
    for (key, value) in numbers {
        filled = filled.replace(&format!("\"{{{{{key}}}}}\""), &value.to_string());
    }
    for (key, value) in [
        ("image", image.unwrap_or_default()),
        ("prompt", request.prompt),
    ] {
        let quoted =
            serde_json::to_string(value).map_err(|error| MediaError::Service(error.to_string()))?;
        filled = filled
            .replace(&format!("\"{{{{{key}}}}}\""), &quoted)
            .replace(&format!("{{{{{key}}}}}"), &quoted[1..quoted.len() - 1]);
    }
    serde_json::from_str(&filled).map_err(|error| {
        MediaError::Service(format!("the ComfyUI workflow is not valid JSON: {error}"))
    })
}

/// The first video among a finished job's `videos`, `gifs` and `images`.
fn output(outputs: &Value) -> Option<(Value, &'static str)> {
    let nodes = outputs.as_object()?;
    ["videos", "gifs", "images"].iter().find_map(|key| {
        nodes
            .values()
            .filter_map(|node| node[*key].as_array())
            .flatten()
            .find_map(|file| {
                let name = file["filename"].as_str()?.to_ascii_lowercase();
                let extension = ["mp4", "webm", "webp", "gif"]
                    .into_iter()
                    .find(|extension| name.ends_with(&format!(".{extension}")))?;
                Some((file.clone(), extension))
            })
    })
}

/// What ComfyUI says went wrong, shortened.
fn failure(status: &Value) -> String {
    let message = status["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|message| message[1]["exception_message"].as_str())
        .unwrap_or("no reason given");
    format!(
        "ComfyUI failed: {}",
        imperium_api::truncate_chars(message.trim(), 300)
    )
}

/// The bytes and type of a PNG, JPEG or WebP inside `root`.
fn project_image(root: &Path, path: &str) -> Result<(Vec<u8>, &'static str), MediaError> {
    let io = |error| MediaError::Io(path.into(), error);
    let root = root.canonicalize().map_err(io)?;
    let file = root.join(path).canonicalize().map_err(io)?;
    if !file.starts_with(&root) {
        return Err(MediaError::Outside(path.into()));
    }
    let refused = |why: &str| MediaError::Service(format!("{path}: {why}"));
    let metadata = std::fs::metadata(&file).map_err(io)?;
    if !metadata.is_file() {
        return Err(refused("not a file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&file)
        .map_err(io)?
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(refused("the image is larger than 20 MiB"));
    }
    // By content, so another file under an image's name is not sent.
    let extension = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        "webp"
    } else {
        return Err(refused("not a PNG, JPEG or WebP image"));
    };
    Ok((bytes, extension))
}

/// Takes the job out of ComfyUI's queue when it is dropped still armed. Only this job is
/// interrupted: another one that is running is left alone.
struct GiveUp {
    http: reqwest::Client,
    url: String,
    id: Option<String>,
}

impl Drop for GiveUp {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (http, url) = (self.http.clone(), self.url.clone());
        runtime.spawn(async move {
            // Best effort: nothing waits for these.
            let _ = http
                .post(format!("{url}/queue"))
                .json(&json!({"delete": [id]}))
                .timeout(CANCEL_TIMEOUT)
                .send()
                .await;
            let Ok(response) = http
                .get(format!("{url}/queue"))
                .timeout(CANCEL_TIMEOUT)
                .send()
                .await
            else {
                return;
            };
            let queue: Value = response.json().await.unwrap_or_default();
            let running = queue["queue_running"]
                .as_array()
                .is_some_and(|jobs| jobs.iter().any(|job| job[1] == id.as_str()));
            if running {
                let _ = http
                    .post(format!("{url}/interrupt"))
                    .json(&json!({"prompt_id": id}))
                    .timeout(CANCEL_TIMEOUT)
                    .send()
                    .await;
            }
        });
    }
}

fn is_loopback(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workflow_without_a_prompt_is_refused_and_numbers_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let workflow = dir.path().join("video.json");
        std::fs::write(&workflow, "{}").unwrap();
        let url = Some("http://127.0.0.1:8188");
        let error = Video::load(url, Some(&workflow), None, 30).unwrap_err();
        assert!(error.contains("video.json"), "{error}");
        assert!(
            Video::load(None, Some(&workflow), None, 30)
                .unwrap()
                .is_none()
        );
        for (frames, fps, width) in [(100_000, 16, 832), (81, 0, 832), (81, 16, 100_000)] {
            let numbers = (Some(frames), Some(fps));
            let size = (Some(width), None);
            assert!(VideoRequest::bounded("p", None, numbers, size, None).is_err());
        }
    }

    #[test]
    fn text_is_escaped_into_the_workflow() {
        let prompt = "say \"{{seed}}\"";
        let request =
            VideoRequest::bounded(prompt, None, (None, None), (None, None), None).unwrap();
        let graph = fill(
            r#"{"a": "{{prompt}}", "b": "a {{prompt}}", "f": "{{frames}}"}"#,
            &request,
            None,
        )
        .unwrap();
        assert_eq!(graph["a"], prompt);
        assert_eq!(graph["b"], format!("a {prompt}"));
        assert_eq!(graph["f"], 81);
    }
}

#[cfg(test)]
mod loopback_tests {
    use super::is_loopback;

    #[test]
    fn a_remote_comfyui_is_not_scheduled() {
        for local in [
            "http://127.0.0.1:8188",
            "http://127.9.9.9",
            "http://[::1]:8188",
            "http://localhost:8188",
        ] {
            assert!(is_loopback(local), "{local}");
        }
        for remote in [
            "http://10.0.0.2:8188",
            "https://comfy.example",
            "http://localhost.example",
            "nonsense",
        ] {
            assert!(!is_loopback(remote), "{remote}");
        }
    }
}
