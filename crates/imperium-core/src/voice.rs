//! Push-to-talk transcription on this machine: a whisper.cpp `whisper-server` the daemon
//! supervises ([`imperium_local::speech`]), used by `voice.transcribe` when
//! `[voice] transcription = "local"`.
//!
//! The server starts on the first recording, keeps running while recordings come, and stops
//! when idle or when a language model needs its memory. Its memory is counted beside the
//! language models' when they are supervised too. A failure (no binary, no model, no room, a
//! server that did not start or answer) reaches the user as the push-to-talk error.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_config::{
    Effective, HarnessMode, LocalWhisperSettings, VoiceSettings, VoiceTranscription,
};
use imperium_local::speech::{
    ProcessSpeechLauncher, SpeechConfig, SpeechError, SpeechServer, WATCH, find_binary,
};
use imperium_local::whisper_runtime;
use imperium_media::{Media, Service};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::VoiceStatusResult;

use crate::state::DaemonState;

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;

/// The model name sent to the server: it has one model loaded and ignores the name.
const MODEL_NAME: &str = "whisper";

/// Whether dictation stays on this computer: `local`, or `auto` with no `[media.transcription]`.
/// A hosted endpoint is used only when the user named it, and then only after consent.
pub(crate) fn runs_locally(settings: &Effective) -> bool {
    match settings.voice.transcription {
        VoiceTranscription::Local => true,
        VoiceTranscription::Hosted => false,
        VoiceTranscription::Auto => settings.media.transcription.is_none(),
    }
}

/// Transcribes a recording with the local whisper, starting it first if it is not running.
pub(crate) async fn transcribe(
    state: &Arc<DaemonState>,
    audio: Vec<u8>,
    file_name: &str,
    language: Option<&str>,
    partial: bool,
) -> Result<String, ErrorObject> {
    let server = server(state, partial).await?;
    // The runtime of language models may have appeared since the last recording.
    if let Some(supervisor) = state.local_supervisor() {
        server.attach(&supervisor);
    }
    let lease = server.acquire().await.map_err(speech_error)?;
    let media = Media {
        transcription: Some(Service {
            base_url: lease.base_url().to_string(),
            api_key: None,
            model: MODEL_NAME.into(),
        }),
        ..Media::default()
    };
    match media
        .transcribe_bytes(&reqwest::Client::new(), audio, file_name, language)
        .await
    {
        Ok(text) => Ok(text),
        Err(error) => {
            // A refused request (4xx) is the recording's fault, not the server's.
            // A failed or slow provisional pass must not cost the final one its server.
            if !partial && !error.is_client_error() {
                lease.failed();
            }
            Err(ErrorObject::new(
                codes::INTERNAL_ERROR,
                format!(
                    "local speech-to-text failed: {error} (see {}; with voice.local.convert on, \
                     recordings are decoded by ffmpeg, which must be installed)",
                    server.config().log.display()
                ),
            ))
        }
    }
}

/// `voice.language` as the request's `language` field: none for `auto`.
pub(crate) fn dictation_language(setting: &str) -> Option<&str> {
    let tag = setting.trim();
    (!tag.is_empty() && !tag.eq_ignore_ascii_case("auto")).then_some(tag)
}

/// The file name of the local model, without resolving or downloading anything.
fn model_name(local: &LocalWhisperSettings) -> String {
    local
        .model
        .as_ref()
        .filter(|model| !model.as_os_str().is_empty())
        .and_then(|model| model.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| local.model_file.clone())
}

/// English-only whisper models carry `.en.` in their name.
fn english_only(model: &str) -> bool {
    model.contains(".en.")
}

/// Refuses a non-English dictation language with an English-only model.
pub(crate) fn check_language(
    local: &LocalWhisperSettings,
    language: Option<&str>,
) -> Result<(), ErrorObject> {
    let model = model_name(local);
    let english = language.is_none_or(|tag| {
        tag.split('-')
            .next()
            .unwrap_or_default()
            .eq_ignore_ascii_case("en")
    });
    if english || !english_only(&model) {
        return Ok(());
    }
    Err(ErrorObject::new(
        codes::INVALID_PARAMS,
        format!(
            "{model} only transcribes English: set voice.local.model_file (or voice.local.model) \
             to a multilingual model such as ggml-base.bin, or set voice.language to auto"
        ),
    ))
}

/// What `voice.status` answers.
pub(crate) fn status(state: &DaemonState) -> VoiceStatusResult {
    let settings = state.settings();
    let voice = &settings.voice;
    let local = runs_locally(&settings);
    let model = if local {
        model_name(&voice.local)
    } else {
        settings
            .media
            .transcription
            .as_ref()
            .map(|t| t.model.clone())
            .unwrap_or_default()
    };
    VoiceStatusResult {
        language: voice.language.clone(),
        english_only: local && english_only(&model),
        model,
        partials: partials_on(voice),
    }
}

/// Provisional text is asked for only with `voice.partials = "on"` and local transcription:
/// `auto` is off, as the voice spike decided.
pub(crate) fn partials_on(voice: &VoiceSettings) -> bool {
    voice.partials == HarnessMode::On && voice.transcription == VoiceTranscription::Local
}

/// Which whisper is kept for this daemon.
#[derive(Default)]
pub(crate) struct SpeechSlot {
    pub(crate) server: Option<Arc<SpeechServer>>,
    /// Given from outside (tests): never rebuilt from the settings.
    pub(crate) fixed: bool,
}

/// Rebuilding happens one at a time, so two recordings do not start two servers.
static REBUILD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The supervised whisper for the settings and the installed runtime as they are now. A changed
/// binary or model stops the old server; no daemon restart is needed.
async fn server(state: &Arc<DaemonState>, partial: bool) -> Result<Arc<SpeechServer>, ErrorObject> {
    let _one = REBUILD.lock().await;
    {
        let slot = state.speech_slot();
        if slot.fixed
            && let Some(server) = &slot.server
        {
            return Ok(Arc::clone(server));
        }
    }
    let settings = state.settings();
    let local = &settings.voice.local;
    // A provisional pass only uses a model that is already here.
    let model = if partial {
        present_model(state, local)?
    } else {
        model_path(state, local).await?
    };
    let (binary, can_gpu) = binary(state, local).await?;
    let config = SpeechConfig {
        binary,
        model,
        gpu: can_gpu && local.gpu != "off",
        threads: local.threads,
        language: local.language.clone(),
        convert: local.convert,
        extra_args: local.extra_args.clone(),
        idle_stop: Duration::from_secs(local.idle_stop_s),
        start_timeout: Duration::from_secs(local.start_timeout_s),
        log: state.data_dir().join("logs").join("whisper.log"),
        watch: WATCH,
    };
    let old = state.speech_server();
    if let Some(old) = old {
        if old.config() == &config {
            return Ok(old);
        }
        old.shutdown().await;
    }
    let built = SpeechServer::new(config, Arc::new(ProcessSpeechLauncher::new()));
    state.speech_slot().server = Some(Arc::clone(&built));
    Ok(built)
}

/// The model file when it is already on disk: a provisional pass never downloads one.
fn present_model(
    state: &DaemonState,
    local: &LocalWhisperSettings,
) -> Result<PathBuf, ErrorObject> {
    local
        .model
        .clone()
        .filter(|model| !model.as_os_str().is_empty())
        .or_else(|| {
            Some(crate::downloads::destination(state, &local.model_repo).join(&local.model_file))
                .filter(|model| model.is_file())
        })
        .ok_or_else(|| {
            ErrorObject::new(
                codes::INVALID_PARAMS,
                "live transcripts wait until the whisper model is on this machine",
            )
        })
}

/// `voice.local.binary`, else the managed install, else `PATH`; and whether it may use the GPU.
async fn binary(
    state: &Arc<DaemonState>,
    local: &LocalWhisperSettings,
) -> Result<(PathBuf, bool), ErrorObject> {
    let configured = local
        .binary
        .as_deref()
        .filter(|path| !path.as_os_str().is_empty());
    if let Some(path) = configured {
        return Ok((path.to_path_buf(), true));
    }
    if let Some(found) = managed_binary(state.data_dir()) {
        return Ok(found);
    }
    match find_binary(None) {
        Ok(path) => Ok((path, true)),
        Err(error) => Err(crate::whisper::needs_runtime(state)
            .await
            .unwrap_or_else(|| speech_error(error))),
    }
}

/// The managed install, when there is one.
pub(crate) fn managed_binary(data_dir: &Path) -> Option<(PathBuf, bool)> {
    let installed = whisper_runtime::installed(data_dir)?;
    Some((
        whisper_runtime::root(data_dir).join(&installed.binary),
        installed.cuda,
    ))
}

/// The model file: `voice.local.model`, else one already on disk (also one an earlier version
/// downloaded). Nothing is fetched here: without one the caller is told what to install.
async fn model_path(
    state: &Arc<DaemonState>,
    local: &LocalWhisperSettings,
) -> Result<PathBuf, ErrorObject> {
    if let Some(model) = local
        .model
        .as_ref()
        .filter(|model| !model.as_os_str().is_empty())
    {
        return Ok(model.clone());
    }
    let configured =
        crate::downloads::destination(state, &local.model_repo).join(&local.model_file);
    if configured.is_file() {
        return Ok(configured);
    }
    if let Some(found) = crate::whisper::installed_model(state) {
        return Ok(found);
    }
    Err(crate::whisper::needs_model(state).await)
}

fn speech_error(error: SpeechError) -> ErrorObject {
    let code = match error {
        SpeechError::Setup(_) | SpeechError::NoRoom { .. } => codes::INVALID_PARAMS,
        SpeechError::Start(_) | SpeechError::TimedOut(_) => codes::INTERNAL_ERROR,
    };
    ErrorObject::new(code, format!("local speech-to-text: {error}"))
}
