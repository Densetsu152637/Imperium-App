//! The media sidecar as the daemon uses it: the `sidecar` speech backend, the approval before the
//! first setup, and `media.setup`.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use imperium_local::media_sidecar::{
    DOCS_PAGE, KOKORO_PIPELINE, KOKORO_VOICES, MediaSidecar, ProcessLauncher, download_bytes,
    is_ready, runtime_dir, setup, torch_extra,
};
use imperium_media::{MediaError, SetupFuture, SetupHook, Speech, SpeechFuture, SpeechGenerator};
use imperium_protocol::methods::MediaSetupResult;
use imperium_protocol::session::ROOT_AGENT;
use serde_json::json;

use crate::state::DaemonState;

/// Speech from the sidecar: its WAV is written to a staging folder, read and removed, and then
/// saved in the project's `media/` with provenance by the daemon.
#[derive(Debug)]
pub(crate) struct SidecarSpeech {
    pub(crate) sidecar: Arc<MediaSidecar>,
    pub(crate) pipeline: String,
    pub(crate) voice: String,
}

static OUTPUTS: AtomicU64 = AtomicU64::new(0);

impl SpeechGenerator for SidecarSpeech {
    fn model(&self) -> &str {
        &self.pipeline
    }

    fn default_voice(&self) -> &str {
        &self.voice
    }

    fn speak<'a>(
        &'a self,
        _http: &'a reqwest::Client,
        text: &'a str,
        voice: &'a str,
    ) -> SpeechFuture<'a> {
        Box::pin(async move {
            // The voice is the model's choice; the sidecar refuses it too.
            if self.pipeline == KOKORO_PIPELINE && !KOKORO_VOICES.contains(&voice) {
                return Err(MediaError::Service(format!(
                    "unknown voice; use one of: {}",
                    KOKORO_VOICES.join(", ")
                )));
            }
            let name = format!(
                "speech-{}-{}.wav",
                imperium_api::time::unix_ms(),
                OUTPUTS.fetch_add(1, Ordering::Relaxed)
            );
            let mut params = json!({"text": text});
            if !voice.is_empty() {
                params["voice"] = json!(voice);
            }
            let written = self
                .sidecar
                .run(&self.pipeline, &name, params)
                .await
                .map_err(|error| MediaError::Service(error.to_string()))?;
            let bytes = std::fs::read(&written)
                .map_err(|error| MediaError::Io(written.display().to_string(), error));
            let _ = std::fs::remove_file(&written);
            Ok(Speech {
                bytes: bytes?,
                extension: "wav",
            })
        })
    }
}

/// What the user is told before anything is downloaded.
fn consent_message(data_dir: &Path, extra: &str) -> String {
    format!(
        "Setting up the local media sidecar downloads about {} MB with uv into {} (see {DOCS_PAGE}). \
         Nothing is downloaded without your consent: run `imperium media setup`.",
        download_bytes(extra) >> 20,
        runtime_dir(data_dir).display()
    )
}

/// Takes the approval card back when the call waiting for it goes away.
pub(crate) struct Withdraw<'a> {
    pub(crate) state: &'a DaemonState,
    pub(crate) id: u64,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        // A no-op once the card was answered.
        self.state
            .approvals()
            .withdraw(self.state, self.id, "the call ended");
    }
}

/// What a call on a server daemon is told: neither a card nor `media.setup` is answered there.
const SERVER_CANNOT_SET_UP: &str = "the local media sidecar is not set up, and it cannot be set \
     up while this daemon runs as a server (daemon.server): run `imperium media setup` with \
     server mode off, or use a hosted speech backend";

/// The card that asks to set the sidecar up.
pub(crate) const APPROVAL_KIND: &str = "media_setup";

/// Asks the user, in the session whose call needs it, before the first setup.
#[derive(Debug)]
pub(crate) struct SetupConsent {
    pub(crate) state: Weak<DaemonState>,
    pub(crate) session_id: String,
}

impl SetupHook for SetupConsent {
    fn ensure_speech(&self) -> SetupFuture<'_> {
        Box::pin(async move {
            let state = self.state.upgrade().ok_or("the daemon is stopping")?;
            if is_ready(state.data_dir()) {
                return Ok(());
            }
            // Nobody may approve a card on a server, so none is raised: it would wait forever.
            if state.settings().daemon.server {
                return Err(SERVER_CANNOT_SET_UP.to_string());
            }
            let extra = state.media_torch_extra();
            // A card of its own, so no permission rule or session mode answers it.
            let (id, answer) = state.approvals().request_for_session(
                &state,
                APPROVAL_KIND,
                &self.session_id,
                ROOT_AGENT,
                format!(
                    "Set up the local media sidecar: download about {} MB with uv into {}",
                    download_bytes(extra) >> 20,
                    runtime_dir(state.data_dir()).display()
                ),
            );
            let _withdraw = Withdraw { state: &state, id };
            if !answer.await.unwrap_or(false) {
                return Err(consent_message(state.data_dir(), extra));
            }
            state.run_media_setup().await
        })
    }
}

/// Runs blocking `work` with the turn: a caller that stops waiting does not stop the work, so
/// the turn goes with it.
async fn holding<T: Send + 'static>(
    turn: tokio::sync::OwnedMutexGuard<()>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        work()
    })
    .await
}

/// Speech files a crash left behind.
fn remove_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("speech-") && name.ends_with(".wav") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

impl DaemonState {
    /// The one media sidecar, its memory accounted beside the local models.
    pub(crate) fn media_sidecar(&self) -> Arc<MediaSidecar> {
        let sidecar = self.media_sidecar.get_or_init(|| {
            let idle = self
                .settings()
                .media
                .sidecar
                .as_ref()
                .map_or(10, |sidecar| sidecar.idle_minutes);
            remove_leftovers(&self.data_dir().join("runtimes").join("media").join("out"));
            MediaSidecar::new(
                Box::new(ProcessLauncher {
                    data_dir: self.data_dir().to_path_buf(),
                }),
                self.data_dir().join("runtimes").join("media").join("out"),
                Duration::from_secs(u64::from(idle.max(1)) * 60),
            )
        });
        // The language-model supervisor may have appeared since the last use.
        if let Some(supervisor) = self.local_supervisor() {
            sidecar.attach(&supervisor);
        }
        sidecar.clone()
    }

    /// The PyTorch build this machine's setup installs.
    fn media_torch_extra(&self) -> &'static str {
        let device = (self.settings().media.sidecar.as_ref())
            .map_or_else(|| "auto".to_string(), |sidecar| sidecar.device.clone());
        torch_extra(&device)
    }

    /// Sets the sidecar up, one setup at a time.
    pub(crate) async fn run_media_setup(&self) -> Result<(), String> {
        let one = Arc::clone(&self.media_setup_lock).lock_owned().await;
        let data_dir = self.data_dir().to_path_buf();
        if is_ready(&data_dir) {
            return Ok(());
        }
        let extra = self.media_torch_extra();
        holding(one, move || setup(&data_dir, extra))
            .await
            .map_err(|error| error.to_string())?
    }

    /// `media.setup`: without consent it only says what setting up would take.
    pub(crate) async fn media_setup(&self, consent: bool) -> Result<MediaSetupResult, String> {
        if consent {
            self.run_media_setup().await?;
        }
        let ready = is_ready(self.data_dir());
        let extra = self.media_torch_extra();
        Ok(MediaSetupResult {
            ready,
            download_bytes: (!ready).then_some(download_bytes(extra)),
            message: Some(if ready {
                "the media sidecar is set up".into()
            } else {
                consent_message(self.data_dir(), extra)
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, MemorySecrets, Paths};
    use imperium_local::media_sidecar::{Launcher, Link};
    use imperium_media::Media;
    use serde_json::Value;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn a_caller_that_stops_waiting_leaves_the_turn_with_the_setup() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let (finish, wait) = std::sync::mpsc::channel::<()>();
        let work = holding(lock.clone().lock_owned().await, move || {
            let _ = wait.recv();
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), work)
                .await
                .is_err()
        );
        assert!(lock.try_lock().is_err(), "the setup still runs");
        finish.send(()).unwrap();
        drop(lock.lock().await);
    }

    #[derive(Debug)]
    struct Fake;

    impl Launcher for Fake {
        fn launch(&self, output_dir: &Path) -> Result<Link, String> {
            let (requests, mut incoming) = mpsc::unbounded_channel::<String>();
            let (outgoing, replies) = mpsc::unbounded_channel();
            let dir = output_dir.to_path_buf();
            tokio::spawn(async move {
                while let Some(line) = incoming.recv().await {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let result = match request["method"].as_str().unwrap() {
                        "pipelines.list" => json!({"pipelines": [{"id": "fake-speech"}]}),
                        "job.run" => {
                            let output = request["params"]["output"].as_str().unwrap();
                            std::fs::write(dir.join(output), b"RIFF").unwrap();
                            json!({})
                        }
                        _ => json!({}),
                    };
                    let reply = json!({"id": request["id"], "result": result});
                    let _ = outgoing.send(reply.to_string());
                }
            });
            Ok(Link {
                requests,
                replies,
                stop: Box::new(|| {}),
            })
        }
    }

    #[tokio::test]
    async fn speech_is_a_wav_saved_with_provenance_and_the_staged_file_is_removed() {
        let staging = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let sidecar = MediaSidecar::new(
            Box::new(Fake),
            staging.path().to_path_buf(),
            Duration::from_secs(60),
        );
        let media = Media {
            speech: Some(Arc::new(SidecarSpeech {
                sidecar,
                pipeline: "fake-speech".into(),
                voice: String::new(),
            })),
            ..Media::default()
        };
        let saved = media
            .speak(&reqwest::Client::new(), project.path(), "hello", None, None)
            .await
            .unwrap();
        assert!(saved.starts_with("media/") && saved.ends_with(".wav"));
        assert_eq!(std::fs::read(project.path().join(&saved)).unwrap(), b"RIFF");
        let provenance = std::fs::read_to_string(project.path().join(format!("{saved}.json")));
        assert!(provenance.unwrap().contains("fake-speech"));
        assert_eq!(std::fs::read_dir(staging.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn kokoro_takes_only_a_listed_voice() {
        let staging = tempfile::tempdir().unwrap();
        let sidecar = MediaSidecar::new(
            Box::new(Fake),
            staging.path().to_path_buf(),
            Duration::from_secs(60),
        );
        let speech = SidecarSpeech {
            sidecar,
            pipeline: KOKORO_PIPELINE.into(),
            voice: "af_heart".into(),
        };
        let http = reqwest::Client::new();
        for voice in ["", "nobody", "../af_heart", "/tmp/x.pt"] {
            let error = speech.speak(&http, "hi", voice).await.unwrap_err();
            assert!(error.to_string().contains("unknown voice"), "{error}");
        }
        assert_eq!(std::fs::read_dir(staging.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_server_daemon_is_told_at_once_and_no_card_waits() {
        let home = tempfile::tempdir().unwrap();
        let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        settings.daemon.server = true;
        let state = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        let hook = SetupConsent {
            state: Arc::downgrade(&state),
            session_id: "s".into(),
        };
        let refused = tokio::time::timeout(Duration::from_secs(5), hook.ensure_speech())
            .await
            .expect("nobody can answer a card here")
            .unwrap_err();
        assert!(refused.contains("daemon.server"), "{refused}");
        assert!(state.approvals().list().is_empty());
    }

    #[tokio::test]
    async fn the_first_call_asks_naming_the_size_and_a_refusal_runs_nothing() {
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::with_secrets(
            Paths::under(home.path()),
            Config::from_layers([Layer::defaults()]).settings().unwrap(),
            None,
            Arc::new(MemorySecrets::new()),
        );
        let hook = SetupConsent {
            state: Arc::downgrade(&state),
            session_id: "s".into(),
        };
        let asked = tokio::spawn(async move { hook.ensure_speech().await });
        let card = loop {
            if let Some(card) = state.approvals().list().pop() {
                break card;
            }
            tokio::task::yield_now().await;
        };
        let size = download_bytes(state.media_torch_extra()) >> 20;
        assert!(
            card.summary.contains(&format!("{size} MB")),
            "{}",
            card.summary
        );
        assert!(state.approvals().respond(card.id, false));
        let refused = asked.await.unwrap().unwrap_err();
        assert!(refused.contains("without your consent"), "{refused}");
        assert!(!runtime_dir(state.data_dir()).exists());

        let without = state.media_setup(false).await.unwrap();
        assert!(!without.ready);
        assert_eq!(
            without.download_bytes,
            Some(download_bytes(state.media_torch_extra()))
        );
        assert!(!runtime_dir(state.data_dir()).exists());
    }
}
