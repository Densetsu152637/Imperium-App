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

use imperium_config::{Effective, LocalWhisperSettings, VoiceTranscription};
use imperium_local::speech::{
    ProcessSpeechLauncher, SpeechConfig, SpeechError, SpeechServer, WATCH, find_binary,
};
use imperium_local::whisper_runtime;
use imperium_media::{Media, Service};
use imperium_protocol::jsonrpc::{ErrorObject, codes};

use crate::state::DaemonState;

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;

/// The model name sent to the server: it has one model loaded and ignores the name.
const MODEL_NAME: &str = "whisper";

/// Whether dictation stays on this computer: `local`, or `auto` with no `[media.transcription]`.
/// A hosted endpoint is used only when the user named it, and then only after consent.
pub(crate) fn runs_locally(settings: &imperium_config::Settings) -> bool {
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
) -> Result<String, ErrorObject> {
    let server = server(state).await?;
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
        .transcribe_bytes(&reqwest::Client::new(), audio, file_name)
        .await
    {
        Ok(text) => Ok(text),
        Err(error) => {
            // A refused request (4xx) is the recording's fault, not the server's.
            if !error.is_client_error() {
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

/// Which whisper is kept for this daemon.
#[derive(Default)]
pub(crate) struct SpeechSlot {
    pub(crate) server: Option<Arc<SpeechServer>>,
    /// Given from outside (tests): never rebuilt from the settings.
    pub(crate) fixed: bool,
}

impl std::fmt::Debug for SpeechSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechSlot")
            .field("fixed", &self.fixed)
            .finish_non_exhaustive()
    }
}

/// Rebuilding happens one at a time, so two recordings do not start two servers.
static REBUILD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The supervised whisper for the settings and the installed runtime as they are now. A changed
/// binary or model stops the old server; no daemon restart is needed.
async fn server(state: &Arc<DaemonState>) -> Result<Arc<SpeechServer>, ErrorObject> {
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
    let model = model_path(state, local).await?;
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
