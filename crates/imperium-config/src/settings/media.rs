use super::*;

/// Media tools (see docs/09-media-generation.md).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaSettings {
    #[serde(default)]
    pub image: Option<ImageSettings>,
    #[serde(default)]
    pub speech: Option<MediaServiceSettings>,
    #[serde(default)]
    pub transcription: Option<MediaServiceSettings>,
    /// `[media.video]`: video generation through ComfyUI.
    #[serde(default)]
    pub video: Option<VideoSettings>,
    /// `[media.sidecar]`: the managed local media process.
    #[serde(default)]
    pub sidecar: Option<MediaSidecarSettings>,
}

/// `[media.video]`. The workflows are API-format ComfyUI files containing `{{prompt}}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct VideoSettings {
    pub comfyui_url: Option<String>,
    /// Text to video.
    pub workflow: Option<PathBuf>,
    /// Image to video.
    pub image_workflow: Option<PathBuf>,
    pub timeout_minutes: u32,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            comfyui_url: None,
            workflow: None,
            image_workflow: None,
            timeout_minutes: 30,
        }
    }
}

/// `[media.sidecar]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct MediaSidecarSettings {
    pub enabled: bool,
    /// `auto`, or the device the models run on.
    pub device: String,
    pub models: Vec<String>,
    /// Minutes without a job before the process stops.
    pub idle_minutes: u32,
}

impl Default for MediaSidecarSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            device: "auto".into(),
            models: Vec::new(),
            idle_minutes: 10,
        }
    }
}

impl MediaSettings {
    /// Forgets a `[media.image]` with the `sidecar` backend, which makes no images: a file that
    /// holds it costs image generation, not the daemon's start. Returns the warning, if any.
    pub(crate) fn drop_unsupported_image(&mut self) -> Option<String> {
        self.image.take_if(|image| image.backend == "sidecar")?;
        Some(
            "ignored [media.image]: the sidecar backend makes no images; use openai or comfyui"
                .to_string(),
        )
    }
}

/// Image generation through an `[endpoints]` entry's OpenAI-compatible images API, or ComfyUI.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ImageSettings {
    /// `openai` (an images API) or `comfyui`.
    pub backend: String,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub comfyui_url: Option<String>,
    /// An API-format ComfyUI workflow containing `{{prompt}}`.
    #[serde(default)]
    pub workflow: Option<PathBuf>,
}

fn openai_backend() -> String {
    "openai".into()
}

/// An OpenAI-compatible speech or transcription service from `[endpoints]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaServiceSettings {
    /// An `[endpoints]` id; empty for a speech backend that needs none.
    #[serde(default)]
    pub endpoint: String,
    pub model: String,
    /// Speech only: `openai` (the endpoint's API) or `sidecar`.
    #[serde(default = "openai_backend")]
    pub backend: String,
    /// Speech only.
    #[serde(default)]
    pub voice: Option<String>,
}

/// Where push-to-talk speech is transcribed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTranscription {
    /// Unset: the `[media.transcription]` endpoint when one is configured, else local.
    #[default]
    Auto,
    /// The `[media.transcription]` endpoint, which may be hosted.
    Hosted,
    /// A whisper.cpp `whisper-server` the daemon runs on this machine ([`LocalWhisperSettings`]).
    Local,
}

/// `[voice]`: push-to-talk transcription (see docs/07-desktop-ui.md#attachments-and-voice-input-implemented).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub transcription: VoiceTranscription,
    pub local: LocalWhisperSettings,
    /// A language tag, or `auto`.
    pub language: String,
    /// Live partial transcripts.
    pub partials: HarnessMode,
    pub input: VoiceInputSettings,
    pub speak: VoiceSpeakSettings,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            transcription: VoiceTranscription::default(),
            local: LocalWhisperSettings::default(),
            language: "auto".into(),
            partials: HarnessMode::Auto,
            input: VoiceInputSettings::default(),
            speak: VoiceSpeakSettings::default(),
        }
    }
}

/// How the recording key works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceInputMode {
    #[default]
    Push,
    Toggle,
}

/// `[voice.input]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct VoiceInputSettings {
    pub mode: VoiceInputMode,
    /// The recording shortcut; empty keeps the app's own.
    pub key: String,
    /// Toggle mode stops by itself after this long.
    pub max_seconds: u32,
}

impl Default for VoiceInputSettings {
    fn default() -> Self {
        Self {
            mode: VoiceInputMode::Push,
            key: String::new(),
            max_seconds: 120,
        }
    }
}

/// The engine that reads replies aloud; `auto` takes the first available.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceEngine {
    #[default]
    Auto,
    Kokoro,
    Piper,
    Os,
    Hosted,
}

/// `[voice.speak]`: reading replies aloud.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct VoiceSpeakSettings {
    pub engine: VoiceEngine,
    /// A voice id; empty is the engine's default.
    pub voice: String,
    /// Playback speed, 0.5 to 2.0.
    pub rate: f64,
    /// Read each finished reply of the focused session.
    pub auto_read: bool,
    pub read_code: bool,
    /// `auto`, `off`, or a voice id.
    pub personality_voice: String,
}

impl Default for VoiceSpeakSettings {
    fn default() -> Self {
        Self {
            engine: VoiceEngine::Auto,
            voice: String::new(),
            rate: 1.0,
            auto_read: false,
            read_code: false,
            personality_voice: "auto".into(),
        }
    }
}

/// `[voice.local]`: the supervised whisper.cpp server used when `voice.transcription = "local"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalWhisperSettings {
    /// The `whisper-server` executable; found on `PATH` when unset.
    pub binary: Option<PathBuf>,
    /// The ggml model file (`ggml-base.en.bin`, ...). Unset, `download` decides.
    pub model: Option<PathBuf>,
    /// With no `model`, fetch `model_file` from `model_repo` through the Hugging Face download
    /// path the first time speech is transcribed. Off by default: nothing downloads unasked.
    pub download: bool,
    pub model_repo: String,
    pub model_file: String,
    /// `auto` offloads to the GPU when it has room beside the loaded models and falls back to
    /// the CPU when it has not; `off` always runs on the CPU.
    pub gpu: String,
    /// CPU threads; 0 lets whisper.cpp choose.
    pub threads: u32,
    /// A language code such as `en`, or `auto`.
    pub language: String,
    /// Seconds without a transcription before the server stops and gives its memory back; 0
    /// keeps it running.
    pub idle_stop_s: u64,
    /// Seconds the server may take to load its model before the start is abandoned.
    pub start_timeout_s: u64,
    /// Decode recordings with ffmpeg first (`--convert`). The app records 16 kHz WAV, which
    /// whisper.cpp reads itself; turn this on for other clients' compressed audio.
    pub convert: bool,
    /// Extra arguments for `whisper-server`.
    pub extra_args: Vec<String>,
}

impl Default for LocalWhisperSettings {
    fn default() -> Self {
        LocalWhisperSettings {
            binary: None,
            model: None,
            download: false,
            model_repo: "ggerganov/whisper.cpp".into(),
            model_file: "ggml-base.en.bin".into(),
            gpu: "auto".into(),
            threads: 0,
            language: "auto".into(),
            idle_stop_s: 300,
            start_timeout_s: 120,
            convert: false,
            extra_args: Vec::new(),
        }
    }
}

#[cfg(test)]
mod convert_tests {
    use super::LocalWhisperSettings;

    #[test]
    fn conversion_is_off_by_default_and_an_explicit_true_is_kept() {
        assert!(!LocalWhisperSettings::default().convert);
        let set: LocalWhisperSettings = toml::from_str("convert = true").unwrap();
        assert!(set.convert);
    }
}
