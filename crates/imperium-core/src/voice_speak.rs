//! `voice.speak` and `voice.stop`: reply text becomes sentences, an engine turns each into audio,
//! and `voice.audio` chunks go to the requesting connection only. Nothing is written to disk or to
//! the session log, and nothing speaks unless a client asks. `auto` never picks the hosted engine,
//! which sits behind the consent gate ([`crate::voice_consent`]).

use crate::state::DaemonState;
use base64::Engine as _;
use imperium_config::VoiceEngine;
use imperium_protocol::jsonrpc::{ErrorObject, Notification, codes};
use imperium_protocol::methods::{
    VOICE_AUDIO, VoiceAudio, VoiceKind, VoiceOffer, VoiceSpeakParams, VoiceSpeakResult,
    VoiceVoicesResult,
};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::mpsc::UnboundedSender;

/// Longest text one request may speak, in characters.
const MAX_TEXT_CHARS: usize = 100_000;
/// Longest piece handed to an engine at once, in characters.
const MAX_SENTENCE_CHARS: usize = 500;

/// What a connection's notifications are queued on.
pub(crate) type Outbox = UnboundedSender<(Notification, usize)>;

/// Audio and its MIME type, or `None` when the client's own voices speak the text.
type Synthesis<'a> =
    Pin<Box<dyn Future<Output = Result<Option<(Vec<u8>, &'static str)>, String>> + Send + 'a>>;

/// A text-to-speech engine. Local engines (Kokoro, Piper) are added behind this.
pub(crate) trait SpeechEngine: Send + Sync {
    fn name(&self) -> &'static str;
    fn synthesize<'a>(&'a self, sentence: &'a str) -> Synthesis<'a>;
}

/// The client's operating-system voices: the daemon only prepares the sentences.
struct OsVoices;

impl SpeechEngine for OsVoices {
    fn name(&self) -> &'static str {
        "os"
    }
    fn synthesize<'a>(&'a self, _sentence: &'a str) -> Synthesis<'a> {
        Box::pin(async { Ok(None) })
    }
}

/// `[media.speech]`, with the client the consent gate handed out.
struct Hosted {
    media: Arc<imperium_media::Media>,
    http: reqwest::Client,
    voice: Option<String>,
    speed: f64,
}

impl SpeechEngine for Hosted {
    fn name(&self) -> &'static str {
        "hosted"
    }
    fn synthesize<'a>(&'a self, sentence: &'a str) -> Synthesis<'a> {
        Box::pin(async move {
            self.media
                .speech_bytes(&self.http, sentence, self.voice.as_deref(), self.speed)
                .await
                .map(|bytes| Some((bytes, "audio/mpeg")))
                .map_err(|error| error.to_string())
        })
    }
}

/// Kokoro in the media sidecar: one job per sentence, its WAV read and removed.
struct Kokoro {
    sidecar: Arc<imperium_local::media_sidecar::MediaSidecar>,
    voice: String,
    speed: f64,
}

static SPOKEN: AtomicU64 = AtomicU64::new(0);

/// Removes the sidecar's file however the job ends, a cancelled one included.
struct Written(std::path::PathBuf);

impl Drop for Written {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl SpeechEngine for Kokoro {
    fn name(&self) -> &'static str {
        "kokoro"
    }
    fn synthesize<'a>(&'a self, sentence: &'a str) -> Synthesis<'a> {
        Box::pin(async move {
            let name = format!(
                "speech-{}-say-{}.wav",
                imperium_api::time::unix_ms(),
                SPOKEN.fetch_add(1, Ordering::Relaxed)
            );
            let written = Written(self.sidecar.output_dir().join(&name));
            let params =
                serde_json::json!({"text": sentence, "voice": self.voice, "speed": self.speed});
            self.sidecar
                .run(
                    imperium_local::media_sidecar::KOKORO_PIPELINE,
                    &name,
                    params,
                )
                .await
                .map_err(|error| error.to_string())?;
            std::fs::read(&written.0)
                .map(|bytes| Some((bytes, "audio/wav")))
                .map_err(|error| format!("the speech file could not be read: {error}"))
        })
    }
}

/// The voices the licence manifest lists for Kokoro.
pub(crate) fn kokoro_voices() -> Vec<String> {
    imperium_media::licenses::manifest()
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.kind == "voice")
        .filter_map(|entry| entry.id.strip_prefix("kokoro-").map(str::to_owned))
        .collect()
}

/// What `voice.voices` answers: the manifest's Kokoro voices that pass the licence check, with
/// their attribution.
pub(crate) fn voices(state: &DaemonState) -> VoiceVoicesResult {
    VoiceVoicesResult {
        voices: kokoro_offers(),
        kokoro_ready: imperium_local::media_sidecar::is_ready(state.data_dir()),
    }
}

fn kokoro_offers() -> Vec<VoiceOffer> {
    imperium_media::licenses::manifest()
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.kind == "voice")
        .filter(|entry| {
            imperium_media::licenses::ALLOWED_LICENSES.contains(&entry.license.as_str())
        })
        .filter_map(|entry| {
            Some(VoiceOffer {
                id: entry.id.strip_prefix("kokoro-")?.to_owned(),
                engine: "kokoro".into(),
                license: entry.license,
                attribution: entry.attribution,
            })
        })
        .collect()
}

/// The engines on this computer: Kokoro once `imperium media setup` has finished. Nothing is
/// downloaded from here.
fn local_engines(state: &DaemonState) -> Vec<Box<dyn SpeechEngine>> {
    if !imperium_local::media_sidecar::is_ready(state.data_dir()) {
        return Vec::new();
    }
    let speak = state.settings().voice.speak.clone();
    let voice = if kokoro_voices().contains(&speak.voice) {
        speak.voice.clone()
    } else {
        imperium_local::media_sidecar::KOKORO_VOICE.to_owned()
    };
    vec![Box::new(Kokoro {
        sidecar: state.media_sidecar(),
        voice,
        speed: speak.rate.clamp(0.5, 2.0),
    })]
}

fn refused(message: &str) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

/// The engine for one request. `local` are the engines registered on this machine (none yet).
fn engine(
    state: &DaemonState,
    os_voices: bool,
    local: Vec<Box<dyn SpeechEngine>>,
) -> Result<Box<dyn SpeechEngine>, ErrorObject> {
    let settings = state.settings();
    let speak = &settings.voice.speak;
    match speak.engine {
        VoiceEngine::Hosted => {
            let endpoint = settings.media.speech.as_ref().map(|s| s.endpoint.clone());
            let media = state.media_backends();
            let found = endpoint.zip(media.and_then(|media| {
                let url = media
                    .speech
                    .as_ref()
                    .and_then(|speech| speech.base_url())?
                    .to_owned();
                Some((media, url))
            }));
            let Some((endpoint, (media, url))) = found else {
                return Err(refused("hosted speech is not set up: add [media.speech]"));
            };
            let http =
                crate::voice_consent::gate(state.data_dir(), &endpoint, &url, VoiceKind::Text)?;
            Ok(Box::new(Hosted {
                media,
                http,
                voice: Some(speak.voice.clone()).filter(|voice| !voice.is_empty()),
                speed: speak.rate.clamp(0.5, 2.0),
            }))
        }
        VoiceEngine::Auto => match local.into_iter().next() {
            Some(found) => Ok(found),
            None if os_voices => Ok(Box::new(OsVoices)),
            None => Err(refused("no voice is available on this computer")),
        },
        VoiceEngine::Os if os_voices => Ok(Box::new(OsVoices)),
        VoiceEngine::Os => Err(refused("this computer has no system voices")),
        VoiceEngine::Kokoro => local
            .into_iter()
            .find(|engine| engine.name() == "kokoro")
            .ok_or_else(|| refused("Kokoro is not set up: run `imperium media setup`")),
        VoiceEngine::Piper => Err(refused("this speech engine is not installed")),
    }
}

/// Markdown as words to be spoken: code blocks are left out unless `read_code`, images and link
/// targets always are.
pub(crate) fn prose(text: &str, read_code: bool) -> String {
    let mut out = String::new();
    let mut fenced = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            if read_code {
                out.push_str(line);
                out.push('\n');
            }
            continue;
        }
        let mut rest = trimmed.trim_start_matches(['#', '>', ' ']);
        rest = rest
            .strip_prefix("- ")
            .or_else(|| rest.strip_prefix("* "))
            .unwrap_or(rest);
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '*' | '`' | '|' | '[' => {}
                '!' if chars.peek() == Some(&'[') => {
                    for skipped in chars.by_ref() {
                        if skipped == ')' {
                            break;
                        }
                    }
                }
                ']' if chars.peek() == Some(&'(') => {
                    for skipped in chars.by_ref() {
                        if skipped == ')' {
                            break;
                        }
                    }
                }
                ']' => {}
                other => out.push(other),
            }
        }
        out.push('\n');
    }
    out
}

/// Sentences and lines, none longer than [`MAX_SENTENCE_CHARS`].
pub(crate) fn sentences(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut current = String::new();
    let mut length = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        length += 1;
        let ends = c == '\n'
            || (matches!(c, '.' | '!' | '?') && chars.peek().is_none_or(|n| n.is_whitespace()))
            || (c.is_whitespace() && length >= MAX_SENTENCE_CHARS)
            || length >= MAX_SENTENCE_CHARS * 2;
        if ends || chars.peek().is_none() {
            if current.chars().any(char::is_alphanumeric) {
                found.push(current.trim().to_string());
            }
            current.clear();
            length = 0;
        }
    }
    found
}

/// The one job of each connection that is speaking.
static JOBS: LazyLock<Mutex<HashMap<u64, (String, tokio::task::AbortHandle)>>> =
    LazyLock::new(Default::default);

fn jobs() -> std::sync::MutexGuard<'static, HashMap<u64, (String, tokio::task::AbortHandle)>> {
    JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sends each sentence's chunk as soon as it is made, until done, failed or the connection closes.
async fn run(
    engine: Box<dyn SpeechEngine>,
    sentences: Vec<String>,
    speak_id: String,
    outbox: Outbox,
) {
    let send = |chunk: VoiceAudio| {
        let value = serde_json::to_value(chunk).unwrap_or_default();
        outbox
            .send((Notification::new(VOICE_AUDIO, value), 0))
            .is_ok()
    };
    let mut seq = 0;
    for sentence in &sentences {
        let made = tokio::select! {
            made = engine.synthesize(sentence) => made,
            () = outbox.closed() => return,
        };
        let mut chunk = VoiceAudio {
            speak_id: speak_id.clone(),
            seq,
            ..VoiceAudio::default()
        };
        match made {
            Ok(Some((bytes, mime))) => {
                chunk.audio = Some(base64::engine::general_purpose::STANDARD.encode(bytes));
                chunk.mime = Some(mime.into());
            }
            Ok(None) => chunk.text = Some(sentence.clone()),
            Err(error) => {
                chunk.error = Some(error);
                chunk.done = true;
                send(chunk);
                return;
            }
        }
        if !send(chunk) {
            return;
        }
        seq += 1;
    }
    send(VoiceAudio {
        speak_id,
        seq,
        done: true,
        ..VoiceAudio::default()
    });
}

/// `voice.speak` for the connection `owner`; its previous job is cancelled.
pub(crate) fn speak(
    state: &DaemonState,
    owner: u64,
    outbox: Outbox,
    params: &VoiceSpeakParams,
) -> Result<VoiceSpeakResult, ErrorObject> {
    if params.text.chars().count() > MAX_TEXT_CHARS {
        return Err(refused("the text is too long to read aloud"));
    }
    let spoken = sentences(&prose(&params.text, state.settings().voice.speak.read_code));
    let engine = engine(state, params.os_voices, local_engines(state))?;
    stop(owner, None);
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let speak_id = format!("speak-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let result = VoiceSpeakResult {
        speak_id: speak_id.clone(),
        engine: engine.name().into(),
    };
    let task = tokio::spawn(run(engine, spoken, speak_id.clone(), outbox));
    jobs().insert(owner, (speak_id, task.abort_handle()));
    Ok(result)
}

/// `voice.stop`: only the caller's own job; aborting it drops the engine and any request in
/// flight.
pub(crate) fn stop(owner: u64, speak_id: Option<&str>) {
    let mut jobs = jobs();
    if jobs
        .get(&owner)
        .is_some_and(|(id, _)| speak_id.is_none_or(|wanted| wanted == id))
        && let Some((_, task)) = jobs.remove(&owner)
    {
        task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes the first sentence at once and never finishes another.
    struct Slow(AtomicU64);

    impl SpeechEngine for Slow {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn synthesize<'a>(&'a self, _sentence: &'a str) -> Synthesis<'a> {
            Box::pin(async move {
                if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
                    std::future::pending::<()>().await;
                }
                Ok(Some((vec![1], "audio/fake")))
            })
        }
    }

    #[tokio::test]
    async fn the_first_chunk_leaves_before_the_last_sentence_and_closing_ends_the_job() {
        let (outbox, mut frames) = tokio::sync::mpsc::unbounded_channel();
        let job = tokio::spawn(run(
            Box::new(Slow(AtomicU64::new(0))),
            vec!["One.".into(), "Two.".into()],
            "s".into(),
            outbox,
        ));
        let (first, _) = frames.recv().await.unwrap();
        assert_eq!(first.method, VOICE_AUDIO);
        drop(frames);
        tokio::time::timeout(std::time::Duration::from_millis(300), job)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn every_offered_voice_names_its_licence_and_attribution() {
        let offers = kokoro_offers();
        assert_eq!(offers.len(), kokoro_voices().len());
        assert!(offers.iter().all(|voice| !voice.attribution.is_empty()
            && imperium_media::licenses::ALLOWED_LICENSES.contains(&voice.license.as_str())));
    }

    #[tokio::test]
    async fn auto_never_picks_the_hosted_engine_and_skips_to_the_system_voices() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let paths = imperium_config::Paths::under(home.path());
        let state = DaemonState::new(paths, settings, None);
        assert_eq!(engine(&state, true, Vec::new()).unwrap().name(), "os");
        assert!(engine(&state, false, Vec::new()).is_err());
        let fake: Box<dyn SpeechEngine> = Box::new(Slow(AtomicU64::new(0)));
        assert_eq!(engine(&state, true, vec![fake]).unwrap().name(), "fake");
    }

    #[test]
    fn only_the_prose_is_spoken() {
        let text = "# Title\nSee [the docs](https://example.com/x). Done!\n```sh\nrm -rf x\n```\n";
        assert_eq!(
            sentences(&prose(text, false)),
            ["Title", "See the docs.", "Done!"]
        );
        assert!(prose(text, true).contains("rm -rf x"));
    }
}

#[cfg(test)]
mod kokoro_tests {
    use super::*;

    #[test]
    fn the_voice_list_is_the_manifests_and_matches_the_sidecars() {
        let mut listed = kokoro_voices();
        listed.sort();
        let mut known: Vec<String> = imperium_local::media_sidecar::KOKORO_VOICES
            .iter()
            .map(|voice| (*voice).to_string())
            .collect();
        known.sort();
        assert_eq!(listed, known);
    }

    #[test]
    fn a_cancelled_job_leaves_no_speech_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("speech-1.wav");
        std::fs::write(&path, b"wav").unwrap();
        drop(Written(path.clone()));
        assert!(!path.exists());
    }
}
