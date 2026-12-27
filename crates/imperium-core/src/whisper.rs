//! `runtime.whisper_*`: the managed `whisper-server` and the whisper models of the licence
//! catalogue. Every download is one the user asked for after seeing its name, source and size;
//! the first call (`approved = false`) only says what would be fetched.

use std::path::PathBuf;
use std::sync::Arc;

use imperium_local::hf::RepoFile;
use imperium_local::whisper_runtime::{self, Offer};
use imperium_media::licenses::{ModelEntry, manifest};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    RuntimeWhisperInstallParams, RuntimeWhisperResult, SpeechModelRow, VoiceServerRow,
};
use serde_json::json;

use crate::state::DaemonState;

const MODEL_KIND: &str = "speech-to-text";

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

fn internal(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, message.into())
}

/// One speech download under way; a second one of the same target is refused until it drops.
struct Claim<'a> {
    state: &'a DaemonState,
    target: String,
}

impl<'a> Claim<'a> {
    fn take(state: &'a DaemonState, target: String) -> Result<Self, ErrorObject> {
        let mut running = (state.speech_downloads.lock()).unwrap_or_else(|held| held.into_inner());
        if !running.insert(target.clone()) {
            return Err(invalid(format!("{target} is already downloading")));
        }
        drop(running);
        Ok(Self { state, target })
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        (self.state.speech_downloads.lock())
            .unwrap_or_else(|held| held.into_inner())
            .remove(&self.target);
    }
}

/// Where a catalogue model comes from.
struct Source {
    repo: String,
    revision: String,
    file: String,
}

/// Reads `https://huggingface.co/<owner>/<repo>/resolve/<revision>/<file>`.
fn source(entry: &ModelEntry) -> Option<Source> {
    let rest = entry.source_url.strip_prefix("https://huggingface.co/")?;
    let (repo, rest) = rest.split_once("/resolve/")?;
    let (revision, file) = rest.split_once('/')?;
    let plain = !file.contains(['/', '\\']) && !file.starts_with('.');
    plain.then(|| Source {
        repo: repo.into(),
        revision: revision.into(),
        file: file.into(),
    })
}

fn catalogue() -> Vec<(ModelEntry, Source)> {
    manifest()
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.kind == MODEL_KIND)
        .filter_map(|entry| source(&entry).map(|from| (entry, from)))
        .collect()
}

fn destination(state: &DaemonState, from: &Source) -> PathBuf {
    crate::downloads::destination(state, &from.repo).join(&from.file)
}

/// A catalogue model already on disk, smallest first as the catalogue lists them.
pub(crate) fn installed_model(state: &DaemonState) -> Option<PathBuf> {
    catalogue()
        .iter()
        .map(|(_, from)| destination(state, from))
        .find(|path| path.is_file())
}

fn needs(name: &str, from: &str, bytes: Option<u64>, model: Option<&str>) -> ErrorObject {
    let size = bytes.map_or_else(
        || "an unknown size".to_string(),
        |bytes| format!("{} MB", bytes >> 20),
    );
    let mut error = ErrorObject::new(
        codes::VOICE_NEEDS_INSTALL,
        format!(
            "local speech-to-text needs {name} ({size} from {from}): install it on the Local \
             models page, or set voice.local.model and voice.local.binary yourself"
        ),
    );
    error.data = Some(json!({"name": name, "source": from, "bytes": bytes, "model": model}));
    error
}

/// The size the hub lists for `from`, when it can be asked. Nothing of the file is fetched.
async fn listed(state: &DaemonState, from: &Source) -> Option<RepoFile> {
    let files = state.hub().files(&from.repo, &from.revision).await.ok()?;
    files.into_iter().find(|file| file.path == from.file)
}

/// The error for a dictation with no model: the one `voice.local.model_file` names, else base.
pub(crate) async fn needs_model(state: &Arc<DaemonState>) -> ErrorObject {
    let wanted = state.settings().voice.local.model_file.clone();
    let mut all = catalogue();
    let at = all
        .iter()
        .position(|(_, from)| from.file == wanted)
        .or_else(|| all.iter().position(|(entry, _)| entry.id == "whisper-base"));
    let Some(at) = at else {
        return invalid("set voice.local.model to a ggml whisper model file");
    };
    let (entry, from) = all.swap_remove(at);
    let size = listed(state, &from).await.map(|file| file.size);
    needs(&entry.id, &entry.source_url, size, Some(&entry.id))
}

/// The server's asset for this computer, or why there is none.
async fn asset(state: &DaemonState) -> Result<&'static str, String> {
    let hardware = crate::onboarding::probe::hardware(state).await;
    let cuda = hardware.gpus.iter().any(|gpu| gpu.vendor == "nvidia");
    whisper_runtime::asset_name(std::env::consts::OS, std::env::consts::ARCH, cuda)
}

async fn offer(state: &DaemonState, latest: bool) -> Result<Offer, ErrorObject> {
    let name = asset(state).await.map_err(invalid)?;
    whisper_runtime::offer(&reqwest::Client::new(), "", name, latest)
        .await
        .map_err(|error| internal(error.to_string()))
}

/// The error for a dictation with no server, where one can be installed.
pub(crate) async fn needs_runtime(state: &Arc<DaemonState>) -> Option<ErrorObject> {
    asset(state).await.ok()?;
    let found = offer(state, false).await.ok();
    Some(needs(
        "whisper-server",
        whisper_runtime::SOURCE,
        found.map(|offer| offer.asset.size),
        None,
    ))
}

fn model_rows(state: &DaemonState) -> Vec<SpeechModelRow> {
    catalogue()
        .into_iter()
        .map(|(entry, from)| {
            let path = destination(state, &from);
            let installed = path.is_file();
            SpeechModelRow {
                id: entry.id,
                source: entry.source_url,
                sha256: entry.sha256,
                installed,
                path: installed.then(|| path.display().to_string()),
            }
        })
        .collect()
}

fn device(gpu: bool) -> String {
    if gpu { "gpu" } else { "cpu" }.into()
}

/// One row per voice server.
fn server_rows(state: &DaemonState) -> Vec<VoiceServerRow> {
    let row =
        |server: &str, running: bool, starting: bool, memory: u64, gpu: bool| VoiceServerRow {
            server: server.into(),
            state: match (running, starting) {
                (_, true) => "starting",
                (true, false) => "running",
                _ => "stopped",
            }
            .into(),
            memory_bytes: memory,
            device: if running { device(gpu) } else { String::new() },
        };
    let speech = state.speech_server();
    let status = speech.as_ref().map(|server| server.status());
    let speech = row(
        "speech",
        status.as_ref().is_some_and(|status| status.running),
        speech.as_ref().is_some_and(|server| server.is_starting()),
        status
            .as_ref()
            .map_or(0, |status| status.vram_bytes + status.ram_bytes),
        status.as_ref().is_some_and(|status| status.gpu),
    );
    let sidecar = state.media_sidecar.get();
    let held = sidecar.map_or((0, 0), |sidecar| sidecar.held());
    let up = sidecar.is_some_and(|sidecar| sidecar.is_running());
    let kokoro = row(
        "kokoro",
        up && held != (0, 0),
        up && held == (0, 0),
        held.0 + held.1,
        held.0 > 0,
    );
    vec![speech, kokoro]
}

/// `runtime.whisper_status`.
pub(crate) async fn status(state: Arc<DaemonState>) -> Result<RuntimeWhisperResult, ErrorObject> {
    let installed = whisper_runtime::installed(state.data_dir());
    let configured = state.settings().voice.local.binary.clone();
    let binary = configured
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| crate::voice::managed_binary(state.data_dir()).map(|(path, _)| path))
        .or_else(|| imperium_local::speech::find_binary(None).ok());
    Ok(RuntimeWhisperResult {
        installed: installed.map(|installed| installed.tag),
        available: None,
        source: Some(whisper_runtime::SOURCE.into()),
        bytes: None,
        binary: binary.map(|path| path.display().to_string()),
        unsupported: asset(&state).await.err(),
        models: model_rows(&state),
        servers: server_rows(&state),
    })
}

/// `runtime.whisper_install` (`latest = false`) and `runtime.whisper_update`. The caller has
/// checked that the user asked. `voice.local.binary` is never touched: it keeps overriding.
pub(crate) async fn install(
    state: Arc<DaemonState>,
    params: RuntimeWhisperInstallParams,
    latest: bool,
) -> Result<RuntimeWhisperResult, ErrorObject> {
    if let Some(id) = &params.model {
        return install_model(state, id, params.approved).await;
    }
    // Taken before anything is asked of the network, and held until the install ends.
    let _one = if params.approved {
        Some(Claim::take(&state, "the speech server".into())?)
    } else {
        None
    };
    let found = offer(&state, latest).await?;
    let mut result = status(Arc::clone(&state)).await?;
    result.available = Some(found.tag.clone());
    result.bytes = Some(found.asset.size);
    if params.approved {
        // The archive, and its unpacked copy beside it.
        let need = found.asset.size.saturating_mul(2);
        crate::downloads::require_space(&state, state.data_dir(), need).await?;
        let installed =
            whisper_runtime::install(&reqwest::Client::new(), "", state.data_dir(), &found)
                .await
                .map_err(|error| internal(error.to_string()))?;
        result = status(Arc::clone(&state)).await?;
        result.installed = Some(installed.tag);
    }
    Ok(result)
}

async fn install_model(
    state: Arc<DaemonState>,
    id: &str,
    approved: bool,
) -> Result<RuntimeWhisperResult, ErrorObject> {
    let (entry, from) = catalogue()
        .into_iter()
        .find(|(entry, _)| entry.id == id)
        .ok_or_else(|| invalid(format!("{id} is not a speech model of the catalogue")))?;
    let claim = if approved {
        Some(Claim::take(&state, format!("{}/{}", from.repo, from.file))?)
    } else {
        None
    };
    let listed = listed(&state, &from).await;
    if approved && !destination(&state, &from).is_file() {
        // `models.download` of the same repository would write the same `.part` file.
        if state.downloads().running(&from.repo) {
            return Err(invalid(format!("{} is already downloading", from.repo)));
        }
        // The catalogue's checksum is the one checked, not the hub's.
        let file = RepoFile {
            path: from.file.clone(),
            size: listed
                .as_ref()
                .map(|file| file.size)
                .ok_or_else(|| internal(format!("could not list {id} on the hub")))?,
            sha256: Some(entry.sha256.clone()),
        };
        let dir = crate::downloads::destination(&state, &from.repo);
        let need = crate::downloads::still_to_download(&dir, std::slice::from_ref(&file));
        crate::downloads::require_space(&state, &dir, need).await?;
        state
            .hub()
            .download(
                &from.repo,
                &from.revision,
                std::slice::from_ref(&file),
                &dir,
                |_| {},
            )
            .await
            .map_err(|error| internal(format!("could not download {id}: {error}")))?;
    }
    drop(claim);
    let mut result = status(state).await?;
    result.source = Some(entry.source_url);
    result.bytes = listed.map(|file| file.size);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_has_the_four_models_with_checksums() {
        let all = catalogue();
        for id in ["tiny", "base", "small", "large-v3-turbo-q5_0"] {
            let found = all
                .iter()
                .find(|(entry, _)| entry.id == format!("whisper-{id}"));
            let (entry, from) = found.unwrap_or_else(|| panic!("whisper-{id}"));
            assert_eq!(entry.sha256.len(), 64);
            assert_eq!(from.repo, "ggerganov/whisper.cpp");
        }
    }

    #[test]
    fn a_second_download_of_one_target_is_refused_until_the_first_ends() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let first = Claim::take(&state, "a".into()).unwrap();
        assert!(Claim::take(&state, "a".into()).is_err());
        assert!(Claim::take(&state, "b".into()).is_ok());
        drop(first);
        assert!(Claim::take(&state, "a".into()).is_ok());
    }

    #[tokio::test]
    async fn an_approved_install_of_what_is_already_downloading_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let (_, from) = catalogue()
            .into_iter()
            .find(|(entry, _)| entry.id == "whisper-base")
            .unwrap();
        let _model = Claim::take(&state, format!("{}/{}", from.repo, from.file)).unwrap();
        let _server = Claim::take(&state, "the speech server".into()).unwrap();
        for model in [Some("whisper-base".to_string()), None] {
            let params = RuntimeWhisperInstallParams {
                model,
                approved: true,
            };
            let error = install(Arc::clone(&state), params, false)
                .await
                .unwrap_err();
            assert!(
                error.message.contains("already downloading"),
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn a_missing_model_is_a_typed_error_with_name_source_and_size() {
        let error = needs(
            "whisper-base",
            "https://example",
            Some(1 << 20),
            Some("whisper-base"),
        );
        assert_eq!(error.code, codes::VOICE_NEEDS_INSTALL);
        let data = error.data.unwrap();
        assert_eq!(data["name"], "whisper-base");
        assert_eq!(data["bytes"], 1 << 20);
    }
}
