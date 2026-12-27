//! The media sidecar as the daemon uses it: the `sidecar` speech backend, the approval before the
//! first setup, and `media.setup`.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use imperium_local::media_sidecar::{
    DOCS_PAGE, MEDIA_DOWNLOAD_BYTES, MediaSidecar, ProcessLauncher, is_ready, runtime_dir, setup,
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
fn consent_message(data_dir: &Path) -> String {
    format!(
        "Setting up the local media sidecar downloads about {} MB with uv into {} (see {DOCS_PAGE}). \
         Nothing is downloaded without your consent: run `imperium media setup`.",
        MEDIA_DOWNLOAD_BYTES >> 20,
        runtime_dir(data_dir).display()
    )
}

/// Takes the approval card back when the call waiting for it goes away.
struct Withdraw<'a> {
    state: &'a DaemonState,
    id: u64,
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        // A no-op once the card was answered.
        self.state
            .approvals()
            .withdraw(self.state, self.id, "the call ended");
    }
}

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
            // A card of its own, so no permission rule or session mode answers it.
            let (id, answer) = state.approvals().request_for_session(
                &state,
                "media_setup",
                &self.session_id,
                ROOT_AGENT,
                format!(
                    "Set up the local media sidecar: download about {} MB with uv into {}",
                    MEDIA_DOWNLOAD_BYTES >> 20,
                    runtime_dir(state.data_dir()).display()
                ),
            );
            let _withdraw = Withdraw { state: &state, id };
            if !answer.await.unwrap_or(false) {
                return Err(consent_message(state.data_dir()));
            }
            state.run_media_setup().await
        })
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

    /// Sets the sidecar up, one setup at a time.
    pub(crate) async fn run_media_setup(&self) -> Result<(), String> {
        let _one = self.media_setup_lock.lock().await;
        let data_dir = self.data_dir().to_path_buf();
        if is_ready(&data_dir) {
            return Ok(());
        }
        tokio::task::spawn_blocking(move || setup(&data_dir))
            .await
            .map_err(|error| error.to_string())?
    }

    /// `media.setup`: without consent it only says what setting up would take.
    pub(crate) async fn media_setup(&self, consent: bool) -> Result<MediaSetupResult, String> {
        if consent {
            self.run_media_setup().await?;
        }
        let ready = is_ready(self.data_dir());
        Ok(MediaSetupResult {
            ready,
            download_bytes: (!ready).then_some(MEDIA_DOWNLOAD_BYTES),
            message: Some(if ready {
                "the media sidecar is set up".into()
            } else {
                consent_message(self.data_dir())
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
        assert!(card.summary.contains("40 MB"), "{}", card.summary);
        assert!(state.approvals().respond(card.id, false));
        let refused = asked.await.unwrap().unwrap_err();
        assert!(refused.contains("without your consent"), "{refused}");
        assert!(!runtime_dir(state.data_dir()).exists());

        let without = state.media_setup(false).await.unwrap();
        assert!(!without.ready);
        assert_eq!(without.download_bytes, Some(MEDIA_DOWNLOAD_BYTES));
        assert!(!runtime_dir(state.data_dir()).exists());
    }
}
