//! Media tools for agents: images through an OpenAI-compatible images API or a ComfyUI
//! workflow, speech through an OpenAI-compatible speech API, and transcription through an
//! OpenAI-compatible transcription API (LocalAI, whisper.cpp front-ends, or hosted services).
//! Results are files in the project's `media/` folder with a provenance file beside each.

#![warn(unreachable_pub)]

pub mod attachments;
pub mod image;
pub mod licenses;
pub mod pdf_draw;
mod speech;
mod tools;
mod video;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_api::ToolSpec;
use serde_json::{Value, json};

pub use image::{
    ComfyUi, ImageConfig, ImageFuture, ImageGenerator, ImageGeneratorBuilder, ImageGenerators,
    OpenAiImages,
};
pub use speech::{OpenAiSpeech, Speech, SpeechFuture, SpeechGenerator};
pub use tools::{
    ClaimFuture, JobScheduler, MediaClaim, MediaJob, MediaTools, NoticeFn, SetupFuture, SetupHook,
};
pub use video::{Video, VideoRequest};

const TIMEOUT: Duration = Duration::from_secs(600);
const COMFY_POLL: Duration = Duration::from_millis(500);

/// An OpenAI-compatible service: base URL (ending before the API path) and optional key.
#[derive(Clone, PartialEq, Eq)]
pub struct Service {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
}

// The key stays out of logs and error messages.
impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("model", &self.model)
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Media {
    pub image: Option<Arc<dyn ImageGenerator>>,
    pub speech: Option<Arc<dyn SpeechGenerator>>,
    pub transcription: Option<Service>,
    pub video: Option<Video>,
}

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("{0} is not configured")]
    NotConfigured(&'static str),
    #[error("{0}")]
    Service(String),
    /// The service answered with an HTTP error status.
    #[error("{message}")]
    Status { status: u16, message: String },
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
    #[error("{0} must be a path inside the project")]
    Outside(String),
}

impl MediaError {
    /// Whether the service refused the request (a 4xx status): the request was at fault, not
    /// the service.
    pub fn is_client_error(&self) -> bool {
        matches!(self, MediaError::Status { status, .. } if (400..500).contains(status))
    }
}

/// The clients speech is sent with follow no redirect, so one answered is a refusal, never a body
/// to read.
fn refuse_redirect(response: reqwest::Response) -> Result<reqwest::Response, MediaError> {
    if response.status().is_redirection() {
        return Err(MediaError::Status {
            status: response.status().as_u16(),
            message: "the service answered with a redirect, which is not followed".into(),
        });
    }
    Ok(response)
}

/// The URL's query and user name are left out: either may hold a key.
fn service_error(mut error: reqwest::Error) -> MediaError {
    if let Some(url) = error.url_mut() {
        url.set_query(None);
        let _ = url.set_username("");
        let _ = url.set_password(None);
    }
    match error.status() {
        Some(status) => MediaError::Status {
            status: status.as_u16(),
            message: error.to_string(),
        },
        None => MediaError::Service(error.to_string()),
    }
}

impl Media {
    pub fn is_empty(&self) -> bool {
        self.image.is_none()
            && self.speech.is_none()
            && self.transcription.is_none()
            && self.video.is_none()
    }

    /// Tool definitions for the configured backends.
    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        let mut specs = Vec::new();
        if self.image.is_some() {
            specs.push(ToolSpec {
                name: "media_image".into(),
                description: "Generate an image from a text prompt; it is saved in the project's media folder.".into(),
                parameters: json!({"type": "object", "properties": {
                    "prompt": {"type": "string"},
                    "width": {"type": "integer"}, "height": {"type": "integer"},
                    "name": {"type": "string", "description": "Short file name, without extension"}
                }, "required": ["prompt"]}),
            });
        }
        if self.speech.is_some() {
            specs.push(ToolSpec {
                name: "media_speak".into(),
                description: "Turn text into speech; the audio is saved in the project's media folder.".into(),
                parameters: json!({"type": "object", "properties": {
                    "text": {"type": "string"}, "voice": {"type": "string"}, "name": {"type": "string"}
                }, "required": ["text"]}),
            });
        }
        if self.transcription.is_some() {
            specs.push(ToolSpec {
                name: "media_transcribe".into(),
                description: "Transcribe an audio file in the project to text.".into(),
                parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
            });
        }
        if self.video.is_some() {
            specs.push(ToolSpec {
                name: "media_video".into(),
                description: "Make a short video from a text prompt, or from a project image and a prompt; it is saved in the project's media folder.".into(),
                parameters: json!({"type": "object", "properties": {
                    "prompt": {"type": "string"},
                    "image": {"type": "string", "description": "PNG, JPEG or WebP in the project to start from"},
                    "frames": {"type": "integer", "minimum": 1, "maximum": 257},
                    "fps": {"type": "integer", "minimum": 1, "maximum": 60},
                    "width": {"type": "integer", "minimum": 64, "maximum": 1920},
                    "height": {"type": "integer", "minimum": 64, "maximum": 1920},
                    "name": {"type": "string", "description": "Short file name, without extension"}
                }, "required": ["prompt"]}),
            });
        }
        specs
    }

    /// Makes a video into `<root>/media/`; returns the saved path relative to `root`.
    pub async fn video(
        &self,
        http: &reqwest::Client,
        root: &Path,
        request: VideoRequest<'_>,
    ) -> Result<String, MediaError> {
        self.video
            .as_ref()
            .ok_or(MediaError::NotConfigured("video generation"))?
            .generate(http, root, request)
            .await
    }

    /// Generates an image into `<root>/media/`; returns the saved path relative to `root`.
    pub async fn image(
        &self,
        http: &reqwest::Client,
        root: &Path,
        prompt: &str,
        size: (u32, u32),
        name: Option<&str>,
    ) -> Result<String, MediaError> {
        let generator = self
            .image
            .as_ref()
            .ok_or(MediaError::NotConfigured("image generation"))?;
        let bytes = generator.generate(http, prompt, size).await?;
        let model = generator.model();
        save(
            root,
            name.unwrap_or(prompt),
            "png",
            &bytes,
            json!({
                "kind": "image", "prompt": prompt, "model": model, "width": size.0, "height": size.1,
            }),
        )
    }

    /// Speaks `text` into `<root>/media/`; returns the saved path relative to `root`.
    pub async fn speak(
        &self,
        http: &reqwest::Client,
        root: &Path,
        text: &str,
        voice: Option<&str>,
        name: Option<&str>,
    ) -> Result<String, MediaError> {
        let generator = self
            .speech
            .as_ref()
            .ok_or(MediaError::NotConfigured("speech"))?;
        let voice = voice.unwrap_or_else(|| generator.default_voice());
        let spoken = generator.speak(http, text, voice).await?;
        save(
            root,
            name.unwrap_or(text),
            spoken.extension,
            &spoken.bytes,
            json!({
                "kind": "speech", "text": text, "voice": voice, "model": generator.model(),
            }),
        )
    }

    /// Speech for `text` as MP3 bytes, or WAV with `wav`; nothing is written.
    pub async fn speech_bytes(
        &self,
        http: &reqwest::Client,
        text: &str,
        voice: Option<&str>,
        speed: f64,
        wav: bool,
    ) -> Result<Vec<u8>, MediaError> {
        let generator = self
            .speech
            .as_ref()
            .ok_or(MediaError::NotConfigured("speech"))?;
        Ok(generator.mp3(http, text, voice, speed, wav).await?.bytes)
    }

    /// Transcribes an audio file inside `root`.
    pub async fn transcribe(
        &self,
        http: &reqwest::Client,
        root: &Path,
        path: &str,
    ) -> Result<String, MediaError> {
        if self.transcription.is_none() {
            return Err(MediaError::NotConfigured("transcription"));
        }
        let relative = Path::new(path);
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(MediaError::Outside(path.into()));
        }
        let bytes = project_audio(root, path)?;
        let name = relative
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "audio".into());
        self.transcribe_bytes(http, bytes, &name, None).await
    }

    /// Transcribes recorded audio (push-to-talk); `file_name`'s extension tells the service
    /// the format, such as `speech.webm`. `language` is a language tag, or `None` to let the
    /// service detect it (the field is then not sent).
    pub async fn transcribe_bytes(
        &self,
        http: &reqwest::Client,
        bytes: Vec<u8>,
        file_name: &str,
        language: Option<&str>,
    ) -> Result<String, MediaError> {
        let service = self
            .transcription
            .as_ref()
            .ok_or(MediaError::NotConfigured("transcription"))?;
        let part = reqwest::multipart::Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = reqwest::multipart::Form::new()
            .text("model", service.model.clone())
            .part("file", part);
        if let Some(language) = language {
            form = form.text("language", language.to_string());
        }
        let response = authorized(
            http.post(format!("{}/audio/transcriptions", service.base_url)),
            service,
        )
        .multipart(form)
        .timeout(TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(service_error)?;
        let body: Value = refuse_redirect(response)?
            .json()
            .await
            .map_err(service_error)?;
        body.get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| MediaError::Service("the transcription had no text".into()))
    }
}

/// The file name a recording of `mime` is sent under, so the service knows its format.
pub fn recording_name(mime: &str) -> &'static str {
    let essence = mime.split(';').next().unwrap_or_default().trim();
    match essence {
        "audio/wav" | "audio/x-wav" | "audio/wave" => "speech.wav",
        "audio/ogg" => "speech.ogg",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "audio/aac" => "speech.m4a",
        "audio/mpeg" | "audio/mp3" => "speech.mp3",
        _ => "speech.webm",
    }
}

fn authorized(request: reqwest::RequestBuilder, service: &Service) -> reqwest::RequestBuilder {
    match &service.api_key {
        Some(key) => request.bearer_auth(key),
        None => request,
    }
}

/// Writes `bytes` to `<root>/media/<slug>-<time>.<ext>` with `<file>.json` provenance.
fn save(
    root: &Path,
    name: &str,
    extension: &str,
    bytes: &[u8],
    provenance: Value,
) -> Result<String, MediaError> {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    let stamp = imperium_api::time::unix_ms();
    let dir = root.join("media");
    std::fs::create_dir_all(&dir)
        .map_err(|error| MediaError::Io(dir.display().to_string(), error))?;
    let file_name = format!(
        "{}-{stamp}.{extension}",
        if slug.is_empty() { "media" } else { &slug }
    );
    let path: PathBuf = dir.join(&file_name);
    std::fs::write(&path, bytes)
        .map_err(|error| MediaError::Io(path.display().to_string(), error))?;
    let mut provenance = provenance;
    provenance["created_unix_ms"] = json!(stamp);
    provenance["bytes"] = json!(bytes.len());
    let meta = dir.join(format!("{file_name}.json"));
    std::fs::write(
        &meta,
        serde_json::to_string_pretty(&provenance).unwrap_or_default(),
    )
    .map_err(|error| MediaError::Io(meta.display().to_string(), error))?;
    Ok(format!("media/{file_name}"))
}

/// The most of an audio file that is read to be transcribed.
const MAX_AUDIO_BYTES: u64 = 100 * 1024 * 1024;

/// The bytes of an audio file inside `root`: a link that leads outside it, anything but a
/// regular file and anything that does not start like audio are not sent.
fn project_audio(root: &Path, path: &str) -> Result<Vec<u8>, MediaError> {
    use std::io::Read;
    let io = |error| MediaError::Io(path.into(), error);
    let root = root.canonicalize().map_err(io)?;
    let file = root.join(path).canonicalize().map_err(io)?;
    if !file.starts_with(&root) {
        return Err(MediaError::Outside(path.into()));
    }
    let refused = |why: &str| MediaError::Service(format!("{path}: {why}"));
    if !std::fs::metadata(&file).map_err(io)?.is_file() {
        return Err(refused("not a file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&file)
        .map_err(io)?
        .take(MAX_AUDIO_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > MAX_AUDIO_BYTES {
        return Err(refused("the file is larger than 100 MiB"));
    }
    if !looks_like_audio(&bytes) {
        return Err(refused("not an audio file"));
    }
    Ok(bytes)
}

/// Whether `bytes` start like a known audio container (WAV, MP3, AAC, Ogg, FLAC, MP4, WebM,
/// AIFF, AMR).
fn looks_like_audio(bytes: &[u8]) -> bool {
    let at = |from: usize, mark: &[u8]| bytes.get(from..from + mark.len()) == Some(mark);
    at(0, b"RIFF") && at(8, b"WAVE")
        || at(0, b"ID3")
        || matches!(bytes, [0xff, second, ..] if second & 0xe0 == 0xe0)
        || at(0, b"OggS")
        || at(0, b"fLaC")
        || at(4, b"ftyp")
        || at(0, b"\x1a\x45\xdf\xa3")
        || at(0, b"FORM")
        || at(0, b"#!AMR")
}

#[cfg(test)]
mod transcribe_tests {
    use super::*;

    #[test]
    fn only_an_audio_file_inside_the_project_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("ok.mp3"), b"ID3\x04rest").unwrap();
        std::fs::write(root.join("text.mp3"), b"-----BEGIN KEY-----").unwrap();
        assert!(project_audio(&root, "ok.mp3").is_ok());
        assert!(project_audio(&root, "text.mp3").is_err());
        #[cfg(unix)]
        {
            std::fs::write(dir.path().join("out.mp3"), b"ID3\x04").unwrap();
            std::os::unix::fs::symlink(dir.path().join("out.mp3"), root.join("link.mp3")).unwrap();
            assert!(matches!(
                project_audio(&root, "link.mp3"),
                Err(MediaError::Outside(_))
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::{get, post};
    use base64::Engine;

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake";

    #[tokio::test]
    async fn openai_compatible_images_speech_and_transcription() {
        let base = serve(Router::new()
            .route("/v1/images/generations", post(|axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body["size"], "512x256");
                axum::Json(json!({"data": [{"b64_json": base64::engine::general_purpose::STANDARD.encode(PNG)}]}))
            }))
            .route("/v1/audio/speech", post(|| async { b"ID3\x01\x02\x03".to_vec() }))
            .route("/v1/audio/transcriptions", post(|| async { axum::Json(json!({"text": "hello world"})) })))
        .await;
        let service = |model: &str| Service {
            base_url: format!("{base}/v1"),
            api_key: None,
            model: model.into(),
        };
        let media = Media {
            image: Some(Arc::new(OpenAiImages {
                service: service("sdxl"),
            })),
            speech: Some(Arc::new(OpenAiSpeech {
                service: service("tts-1"),
                voice: "alloy".into(),
            })),
            transcription: Some(service("whisper-1")),
            ..Media::default()
        };
        assert_eq!(media.tool_specs().len(), 3);
        let root = tempfile::tempdir().unwrap();
        let http = reqwest::Client::new();
        let image = media
            .image(&http, root.path(), "A red fox, at dawn!", (512, 256), None)
            .await
            .unwrap();
        assert!(
            image.starts_with("media/a-red-fox-at-dawn-") && image.ends_with(".png"),
            "{image}"
        );
        assert_eq!(std::fs::read(root.path().join(&image)).unwrap(), PNG);
        let provenance: Value = serde_json::from_str(
            &std::fs::read_to_string(root.path().join(format!("{image}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(provenance["prompt"], "A red fox, at dawn!");
        assert_eq!(provenance["model"], "sdxl");
        let audio = media
            .speak(&http, root.path(), "Hello", None, Some("greeting"))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(root.path().join(&audio)).unwrap(),
            b"ID3\x01\x02\x03"
        );
        assert_eq!(
            media.transcribe(&http, root.path(), &audio).await.unwrap(),
            "hello world"
        );
        assert!(matches!(
            media.transcribe(&http, root.path(), "../x.mp3").await,
            Err(MediaError::Outside(_))
        ));
    }

    #[tokio::test]
    async fn comfyui_workflows_get_the_prompt_and_return_the_first_image() {
        let base = serve(Router::new()
            .route("/prompt", post(|axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body["prompt"]["6"]["inputs"]["text"], "a \"quoted\" castle");
                assert_eq!(body["prompt"]["5"]["inputs"]["width"], 640);
                axum::Json(json!({"prompt_id": "p1"}))
            }))
            .route("/history/p1", get(|| async {
                axum::Json(json!({"p1": {"outputs": {"9": {"images": [{"filename": "out.png", "subfolder": "", "type": "output"}]}}}}))
            }))
            .route("/view", get(|| async { PNG.to_vec() })))
        .await;
        let workflow = r#"{"5": {"inputs": {"width": "{{width}}", "height": "{{height}}"}},
                          "6": {"inputs": {"text": "{{prompt}}", "seed": "{{seed}}"}}}"#;
        let media = Media {
            image: Some(Arc::new(ComfyUi {
                url: base,
                workflow: workflow.into(),
            })),
            ..Media::default()
        };
        let root = tempfile::tempdir().unwrap();
        let path = media
            .image(
                &reqwest::Client::new(),
                root.path(),
                "a \"quoted\" castle",
                (640, 480),
                Some("castle"),
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(root.path().join(&path)).unwrap(), PNG);
        let provenance: Value = serde_json::from_str(
            &std::fs::read_to_string(root.path().join(format!("{path}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(provenance["model"], "comfyui workflow");
    }

    /// Returns the prompt's bytes as the "image".
    #[derive(Debug)]
    struct Echo;

    impl ImageGenerator for Echo {
        fn model(&self) -> &str {
            "echo"
        }

        fn generate<'a>(
            &'a self,
            _http: &'a reqwest::Client,
            prompt: &'a str,
            size: (u32, u32),
        ) -> ImageFuture<'a> {
            Box::pin(async move { Ok(format!("{prompt} {}x{}", size.0, size.1).into_bytes()) })
        }
    }

    fn no_service() -> Option<Service> {
        None
    }

    #[tokio::test]
    async fn custom_generators_plug_into_the_registry_and_media() {
        let mut generators = ImageGenerators::default();
        generators.register("echo", |_| Some(Arc::new(Echo) as Arc<dyn ImageGenerator>));
        let config = ImageConfig {
            comfyui_url: None,
            workflow: None,
            service: &no_service,
        };
        let media = Media {
            image: generators.build("echo", &config),
            ..Media::default()
        };
        assert_eq!(media.tool_specs()[0].name, "media_image");
        let root = tempfile::tempdir().unwrap();
        let path = media
            .image(&reqwest::Client::new(), root.path(), "a fox", (8, 4), None)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(root.path().join(&path)).unwrap(),
            b"a fox 8x4"
        );
        let provenance: Value = serde_json::from_str(
            &std::fs::read_to_string(root.path().join(format!("{path}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(provenance["model"], "echo");
    }

    #[test]
    fn built_in_generators_need_their_settings_and_unknown_names_use_openai() {
        let generators = ImageGenerators::default();
        let resolved = std::sync::atomic::AtomicUsize::new(0);
        let missing = || {
            resolved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            None
        };
        let empty = ImageConfig {
            comfyui_url: None,
            workflow: None,
            service: &missing,
        };
        for name in ["comfyui", "openai", "anything"] {
            assert!(generators.build(name, &empty).is_none(), "{name}");
        }
        assert_eq!(
            resolved.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "comfyui does not resolve the endpoint"
        );

        let dir = tempfile::tempdir().unwrap();
        let workflow = dir.path().join("workflow.json");
        std::fs::write(&workflow, r#"{"6": {"inputs": {"text": "{{prompt}}"}}}"#).unwrap();
        let service = || {
            Some(Service {
                base_url: "http://127.0.0.1:8080/v1".into(),
                api_key: None,
                model: "sdxl".into(),
            })
        };
        let configured = ImageConfig {
            comfyui_url: Some("http://127.0.0.1:9000/"),
            workflow: Some(&workflow),
            service: &service,
        };
        assert_eq!(
            generators.build("comfyui", &configured).unwrap().model(),
            "comfyui workflow"
        );
        assert_eq!(
            generators.build("anything", &configured).unwrap().model(),
            "sdxl"
        );
    }
}

#[cfg(test)]
mod language_tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[tokio::test]
    async fn a_hosted_request_carries_the_language_only_when_one_is_chosen() {
        let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&bodies);
        let app = axum::Router::new().route(
            "/v1/audio/transcriptions",
            axum::routing::post(move |body: String| async move {
                seen.lock().unwrap().push(body);
                axum::Json(json!({"text": "ok"}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let media = Media {
            transcription: Some(Service {
                base_url,
                api_key: None,
                model: "whisper-1".into(),
            }),
            ..Media::default()
        };
        let http = reqwest::Client::new();
        for language in [Some("de"), None] {
            media
                .transcribe_bytes(&http, vec![1], "speech.wav", language)
                .await
                .unwrap();
        }
        let bodies = bodies.lock().unwrap();
        assert!(bodies[0].contains("name=\"language\"\r\n\r\nde"));
        assert!(!bodies[1].contains("name=\"language\""));
    }
}
