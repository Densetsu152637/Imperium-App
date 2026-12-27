//! The session's media tools as a [`ToolProvider`]: `media_image`, `media_video`,
//! `media_speak` and `media_transcribe`, for the configured backends.

use std::sync::Arc;

use imperium_api::{
    ToolCheck, ToolContext, ToolEvent, ToolFuture, ToolProvider, ToolSpec, parse_arguments,
    truncate_chars,
};
use serde::Deserialize;

use crate::{Media, VideoRequest};

/// Media tools for a session. Every call asks first (it may cost money or send data to a
/// service) unless the user allowed the tool for the session.
pub type SetupFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>;

/// Run before speech, so a local backend that is not set up can ask the user first.
pub trait SetupHook: Send + Sync + std::fmt::Debug {
    fn ensure_speech(&self) -> SetupFuture<'_>;
}

/// A job that competes with the language models for this machine's memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaJob {
    /// Speech from the local sidecar.
    Speech,
    /// Video on a ComfyUI running on this machine.
    Video,
}

/// Held while the job runs; dropping it releases the memory.
pub type MediaClaim = Box<dyn Send>;
/// Tells the session's clients something while the job waits.
pub type NoticeFn<'a> = dyn Fn(String) + Send + Sync + 'a;
pub type ClaimFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<MediaClaim, String>> + Send + 'a>>;

/// Makes room for a job before it runs; `Err` says why it must not.
pub trait JobScheduler: Send + Sync + std::fmt::Debug {
    fn claim<'a>(&'a self, job: MediaJob, notice: &'a NoticeFn<'a>) -> ClaimFuture<'a>;
}

#[derive(Debug, Clone)]
pub struct MediaTools {
    /// Schedules the speech sidecar, when speech runs there.
    local_speech: bool,
    scheduler: Option<Arc<dyn JobScheduler>>,
    setup: Option<Arc<dyn SetupHook>>,
    media: Arc<Media>,
    http: reqwest::Client,
}

impl MediaTools {
    /// Runs `hook` before each speech call.
    pub fn with_setup(mut self, hook: Arc<dyn SetupHook>) -> Self {
        self.setup = Some(hook);
        self
    }

    /// Schedules local jobs through `scheduler`: video on a loopback ComfyUI, and speech when
    /// `local_speech` says it runs on this machine.
    pub fn with_scheduler(mut self, scheduler: Arc<dyn JobScheduler>, local_speech: bool) -> Self {
        self.scheduler = Some(scheduler);
        self.local_speech = local_speech;
        self
    }

    async fn claim(
        &self,
        job: MediaJob,
        context: &ToolContext<'_>,
    ) -> Result<Option<MediaClaim>, String> {
        let Some(scheduler) = &self.scheduler else {
            return Ok(None);
        };
        let notice = |message: String| (context.emit)(ToolEvent::Notice { message });
        scheduler.claim(job, &notice).await.map(Some)
    }

    pub fn new(media: Arc<Media>) -> Self {
        MediaTools {
            local_speech: false,
            scheduler: None,
            setup: None,
            media,
            http: reqwest::Client::new(),
        }
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    voice: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    frames: Option<u32>,
    #[serde(default)]
    fps: Option<u32>,
}

impl Args {
    fn video(&self) -> Result<VideoRequest<'_>, String> {
        VideoRequest::bounded(
            &self.prompt,
            self.image.as_deref(),
            (self.frames, self.fps),
            (self.width, self.height),
            self.name.as_deref(),
        )
    }
}

impl ToolProvider for MediaTools {
    fn specs(&self) -> Vec<ToolSpec> {
        self.media.tool_specs()
    }

    fn handles(&self, name: &str) -> bool {
        matches!(
            name,
            "media_image" | "media_video" | "media_speak" | "media_transcribe"
        )
    }

    fn check(&self, name: &str, arguments: &str) -> Result<ToolCheck, String> {
        let args: Args = parse_arguments(arguments)?;
        let summary = match name {
            "media_image" => format!("generate an image: {}", truncate_chars(&args.prompt, 200)),
            "media_video" => {
                let video = args.video()?;
                let host = self.media.video.as_ref().map(crate::Video::host);
                // What is sent and where comes first, so a long prompt cannot push it away.
                format!(
                    "generate a video on ComfyUI at {}: {} frames at {} fps, {}x{}, {:.1} s, image {}: {}",
                    host.as_deref().unwrap_or("?"),
                    video.frames,
                    video.fps,
                    video.size.0,
                    video.size.1,
                    f64::from(video.frames) / f64::from(video.fps),
                    video
                        .image
                        .map_or_else(|| "none".into(), |path| format!("{path:?}")),
                    truncate_chars(video.prompt, 200)
                )
            }
            "media_speak" => format!("speak: {}", truncate_chars(&args.text, 200)),
            _ => format!("transcribe {}", args.path),
        };
        Ok(ToolCheck {
            summary,
            ask: true,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        context: &'a ToolContext<'a>,
        name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let args: Args = parse_arguments(arguments)?;
            let (media, http, root) = (&self.media, &self.http, context.root);
            let result = match name {
                "media_image" => {
                    let size = (args.width.unwrap_or(1024), args.height.unwrap_or(1024));
                    media
                        .image(http, root, &args.prompt, size, args.name.as_deref())
                        .await
                        .map(|path| {
                            (context.emit)(ToolEvent::MediaCreated {
                                path: path.clone(),
                                kind: "image".into(),
                                prompt: args.prompt.clone(),
                            });
                            format!("saved {path}")
                        })
                }
                "media_video" => {
                    let request = args.video()?;
                    let _claim = match media.video.as_ref() {
                        // A ComfyUI on another machine uses none of this one's memory.
                        Some(video) if video.is_loopback() => {
                            self.claim(MediaJob::Video, context).await?
                        }
                        _ => None,
                    };
                    media.video(http, root, request).await.map(|path| {
                        (context.emit)(ToolEvent::MediaCreated {
                            path: path.clone(),
                            kind: "video".into(),
                            prompt: args.prompt.clone(),
                        });
                        format!("saved {path}")
                    })
                }
                "media_speak" => {
                    if let Some(hook) = &self.setup {
                        hook.ensure_speech().await?;
                    }
                    let _claim = if self.local_speech {
                        self.claim(MediaJob::Speech, context).await?
                    } else {
                        None
                    };
                    media
                        .speak(
                            http,
                            root,
                            &args.text,
                            args.voice.as_deref(),
                            args.name.as_deref(),
                        )
                        .await
                        .map(|path| {
                            (context.emit)(ToolEvent::MediaCreated {
                                path: path.clone(),
                                kind: "speech".into(),
                                prompt: args.text.clone(),
                            });
                            format!("saved {path}")
                        })
                }
                _ => media.transcribe(http, root, &args.path).await,
            };
            result.map_err(|error| error.to_string())
        })
    }
}
