//! `voice.speak` and `voice.stop`: reply text becomes sentences, an engine turns each into audio,
//! and `voice.audio` chunks go to the requesting connection only. Nothing is written to disk or to
//! the session log, and nothing speaks unless a client asks. `auto` never picks the hosted engine,
//! which sits behind the consent gate ([`crate::voice_consent`]).

use crate::state::DaemonState;
use crate::voice_fx::{self, Stage};
use crate::voice_profile::{self, Profile};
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

/// What one utterance is spoken with: the user's voice settings and a personality's profile.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Speaking {
    kokoro: String,
    hosted: String,
    /// The operating system's voice, when the profile or an override names one.
    os: Option<String>,
    rate: f64,
    /// Rate and pitch for the client's own voices; `None` keeps the client's settings.
    profiled: Option<(u32, u32)>,
    /// Effects for the clips the daemon makes. The client's own voices get none.
    fx: Vec<Stage>,
}

/// `setting` is `voice.speak.personality_voice`: `auto`, `off`, or a voice id that replaces the
/// profile's voice. `profile` is the one to apply, already chosen. A profile with no voice for an
/// engine leaves the user's own there.
fn resolve(
    profile: Option<Profile>,
    setting: &str,
    user_voice: &str,
    user_rate: f64,
    kokoro: &[String],
) -> Speaking {
    let chosen = Some(setting.trim()).filter(|id| !matches!(*id, "" | "auto" | "off"));
    let base = profile.as_ref().map(|profile| profile.base.clone());
    let base = base.unwrap_or_default();
    let listed = [
        chosen,
        base.kokoro.as_ref().map(|base| base.voice.as_str()),
        Some(user_voice),
    ]
    .into_iter()
    .flatten()
    .find(|voice| kokoro.iter().any(|known| known == voice))
    .unwrap_or(imperium_local::media_sidecar::KOKORO_VOICE);
    let rate = (user_rate * profile.as_ref().map_or(1.0, |profile| profile.rate)).clamp(0.5, 2.0);
    let percent = |value: f64| (value * 100.0).round() as u32;
    Speaking {
        kokoro: listed.to_owned(),
        hosted: chosen.unwrap_or(user_voice).to_owned(),
        os: chosen
            .map(str::to_owned)
            .or_else(|| base.os.map(|base| base.voice)),
        rate,
        profiled: profile
            .as_ref()
            .map(|profile| (percent(rate), percent(profile.pitch))),
        fx: profile.map(|profile| profile.fx).unwrap_or_default(),
    }
}

/// How to speak now: the active personality's profile, or `preview`'s. Read for every utterance,
/// so a switch of personality or setting applies from the next one.
fn speaking(state: &DaemonState, preview: Option<&str>) -> Speaking {
    let settings = state.settings();
    let speak = &settings.voice.speak;
    let off = speak.personality_voice.trim() == "off";
    let profile = if preview.is_none() && off {
        None
    } else {
        let sources = state.personality_sources();
        let id = match preview {
            Some(id) => Some(id.to_owned()),
            None => sources
                .select(&settings.policy.personality)
                .personality
                .map(|personality| personality.info.id),
        };
        id.and_then(|id| voice_profile::find(&sources, &id))
    };
    resolve(
        profile,
        &speak.personality_voice,
        &speak.voice,
        speak.rate,
        &kokoro_voices(),
    )
}

/// `[media.speech]`, with the client the consent gate handed out.
struct Hosted {
    media: Arc<imperium_media::Media>,
    http: reqwest::Client,
    voice: Option<String>,
    speed: f64,
    /// Ask for WAV, which the effects need.
    wav: bool,
}

impl SpeechEngine for Hosted {
    fn name(&self) -> &'static str {
        "hosted"
    }
    fn synthesize<'a>(&'a self, sentence: &'a str) -> Synthesis<'a> {
        Box::pin(async move {
            self.media
                .speech_bytes(
                    &self.http,
                    sentence,
                    self.voice.as_deref(),
                    self.speed,
                    self.wav,
                )
                .await
                .map(|bytes| {
                    let mime = if self.wav { "audio/wav" } else { "audio/mpeg" };
                    Some((bytes, mime))
                })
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

/// The ids of [`kokoro_offers`]: what a request, a setting or a profile may resolve to.
pub(crate) fn kokoro_voices() -> Vec<String> {
    kokoro_offers().into_iter().map(|voice| voice.id).collect()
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
            // The manifest lists every Kokoro voice; setup downloads, and the sidecar runs, only
            // these.
            let id = entry.id.strip_prefix("kokoro-")?;
            imperium_local::media_sidecar::KOKORO_VOICES
                .contains(&id)
                .then_some(())?;
            Some(VoiceOffer {
                id: id.to_owned(),
                engine: "kokoro".into(),
                license: entry.license,
                attribution: entry.attribution,
            })
        })
        .collect()
}

/// The engines on this computer: Kokoro once `imperium media setup` has finished. Nothing is
/// downloaded from here.
fn local_engines(state: &DaemonState, speaking: &Speaking) -> Vec<Box<dyn SpeechEngine>> {
    if !imperium_local::media_sidecar::is_ready(state.data_dir()) {
        return Vec::new();
    }
    vec![Box::new(Kokoro {
        sidecar: state.media_sidecar(),
        voice: speaking.kokoro.clone(),
        speed: speaking.rate,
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
    speaking: &Speaking,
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
                voice: Some(speaking.hosted.clone()).filter(|voice| !voice.is_empty()),
                speed: speaking.rate,
                wav: !speaking.fx.is_empty(),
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
    speaking: Speaking,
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
                let bytes = if mime == "audio/wav" {
                    voice_fx::apply_wav(&speaking.fx, bytes)
                } else {
                    bytes
                };
                chunk.audio = Some(base64::engine::general_purpose::STANDARD.encode(bytes));
                chunk.mime = Some(mime.into());
            }
            Ok(None) => {
                chunk.text = Some(sentence.clone());
                chunk.voice = speaking.os.clone();
                chunk.rate_percent = speaking.profiled.map(|(rate, _)| rate);
                chunk.pitch_percent = speaking.profiled.map(|(_, pitch)| pitch);
            }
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
    let speaking = speaking(state, params.personality.as_deref());
    let local = local_engines(state, &speaking);
    let engine = engine(state, params.os_voices, local, &speaking)?;
    let text = match engine.name() {
        "hosted" => for_hosted(state, params)?,
        _ => params.text.clone(),
    };
    let spoken = sentences(&prose(&text, state.settings().voice.speak.read_code));
    stop(owner, None);
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let speak_id = format!("speak-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let result = VoiceSpeakResult {
        speak_id: speak_id.clone(),
        engine: engine.name().into(),
    };
    let task = tokio::spawn(run(engine, spoken, speak_id.clone(), outbox, speaking));
    jobs().insert(owner, (speak_id, task.abort_handle()));
    Ok(result)
}

/// The text a hosted speech service may be sent: never that of a conversation holding labels
/// (one the user declassified holds none), and without what a hosted model's request is kept free
/// of: stored secrets, and memory that stays on this computer. Refused when those cannot be read.
fn for_hosted(state: &DaemonState, params: &VoiceSpeakParams) -> Result<String, ErrorObject> {
    let session = params.session_id.as_deref();
    // Listening is the user's own act, so their declassification counts here.
    let held = |id: &str| {
        imperium_engine::root_holds_labels(&imperium_engine::journal_events(
            &state.journal_path(id),
        ))
    };
    if session.is_some_and(held) {
        return Err(refused(
            "this conversation holds labelled (secret) text, which is not sent to hosted speech",
        ));
    }
    let secrets = Arc::new(crate::export::redaction::SessionSecrets {
        state: state.me.clone(),
        session_id: session.unwrap_or_default().to_owned(),
    });
    imperium_engine::text_for_hosted(&params.text, "the hosted speech service", secrets)
        .map_err(|error| refused(&error))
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

    #[test]
    fn declassifying_lets_a_conversation_be_read_aloud_again() {
        use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};

        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(paths, settings, None);
        let journal = state.journal_path("s1");
        std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
        let labelled = SessionEvent::ConversationLabelled {
            conversation: 1,
            message: 0,
            labels: 1,
        };
        let params: VoiceSpeakParams = serde_json::from_value(
            serde_json::json!({"message_id": "m", "text": "hello", "session_id": "s1"}),
        )
        .unwrap();
        let write = |events: &[&SessionEvent]| {
            let lines: String = events
                .iter()
                .map(|&event| {
                    let event = AgentEvent {
                        agent_id: ROOT_AGENT.to_owned(),
                        event: event.clone(),
                    };
                    serde_json::to_string(&event).unwrap() + "\n"
                })
                .collect();
            std::fs::write(&journal, lines).unwrap();
        };
        write(&[&labelled]);
        assert!(for_hosted(&state, &params).is_err());
        write(&[&labelled, &SessionEvent::ConversationDeclassified {}]);
        assert_eq!(for_hosted(&state, &params).unwrap(), "hello");
        write(&[
            &labelled,
            &SessionEvent::ConversationDeclassified {},
            &labelled,
        ]);
        assert!(for_hosted(&state, &params).is_err());
    }

    #[tokio::test]
    async fn the_first_chunk_leaves_before_the_last_sentence_and_closing_ends_the_job() {
        let (outbox, mut frames) = tokio::sync::mpsc::unbounded_channel();
        let job = tokio::spawn(run(
            Box::new(Slow(AtomicU64::new(0))),
            vec!["One.".into(), "Two.".into()],
            "s".into(),
            outbox,
            Speaking::default(),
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
        let with = Speaking::default();
        assert_eq!(
            engine(&state, true, Vec::new(), &with).unwrap().name(),
            "os"
        );
        assert!(engine(&state, false, Vec::new(), &with).is_err());
        let fake: Box<dyn SpeechEngine> = Box::new(Slow(AtomicU64::new(0)));
        assert_eq!(
            engine(&state, true, vec![fake], &with).unwrap().name(),
            "fake"
        );
    }

    #[test]
    fn auto_uses_the_profile_off_ignores_it_and_an_id_replaces_its_voice() {
        let kokoro = kokoro_voices();
        let profile = voice_profile::parse(
            "archetype = \"sage\"\nrate = 1.5\n[base.kokoro]\nvoice = \"bm_george\"\n\
             [[fx]]\nstage = \"lowpass\"\ncutoff_hz = 3000.0",
        )
        .unwrap();
        let auto = resolve(Some(profile.clone()), "auto", "af_bella", 1.0, &kokoro);
        assert_eq!((auto.kokoro.as_str(), auto.rate), ("bm_george", 1.5));
        assert_eq!((auto.fx.len(), auto.hosted.as_str()), (1, "af_bella"));
        // Off: the caller passes no profile.
        let off = resolve(None, "off", "af_bella", 1.0, &kokoro);
        assert_eq!((off.kokoro.as_str(), off.rate), ("af_bella", 1.0));
        assert!(off.fx.is_empty() && off.profiled.is_none() && off.os.is_none());
        let chosen = resolve(Some(profile), "am_adam", "af_bella", 2.0, &kokoro);
        assert_eq!((chosen.kokoro.as_str(), chosen.rate), ("am_adam", 2.0));
        assert_eq!(chosen.os.as_deref(), Some("am_adam"));
        // No voice for the engine: the user's own, with what still applies.
        let bare = voice_profile::parse("archetype = \"sage\"\nrate = 0.8").unwrap();
        let bare = resolve(Some(bare), "auto", "af_bella", 1.0, &kokoro);
        assert_eq!((bare.kokoro.as_str(), bare.rate), ("af_bella", 0.8));
    }

    #[tokio::test]
    async fn switching_personality_applies_from_the_next_utterance() {
        let home = tempfile::tempdir().unwrap();
        let mut settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        settings.policy.personality = "luxion".into();
        let paths = imperium_config::Paths::under(home.path());
        let state = DaemonState::new(paths.clone(), settings.clone(), None);
        assert!(!speaking(&state, None).fx.is_empty());
        assert!(!speaking(&state, Some("luxion")).fx.is_empty());
        settings.policy.personality = "none".into();
        let state = DaemonState::new(paths, settings, None);
        assert!(speaking(&state, None).fx.is_empty());
        // A preview of another personality applies its profile.
        assert!(!speaking(&state, Some("luxion")).fx.is_empty());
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
        // A voice the sidecar does not run falls back to the default one.
        let other = resolve(None, "auto", "ef_dora", 1.0, &kokoro_voices());
        assert_eq!(other.kokoro, imperium_local::media_sidecar::KOKORO_VOICE);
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

#[cfg(test)]
mod hosted_tests {
    use imperium_config::{Config, Layer, MemorySecrets, Paths, SecretStore as _};

    use super::*;

    #[test]
    fn hosted_speech_is_sent_no_stored_secret() {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let secrets = MemorySecrets::new();
        secrets
            .store(&"github.token".parse().unwrap(), "plainlookingvalue1")
            .unwrap();
        let state =
            DaemonState::with_secrets(Paths::under(home.path()), settings, None, Arc::new(secrets));
        let params = VoiceSpeakParams {
            message_id: "m".into(),
            text: "The password is plainlookingvalue1.".into(),
            os_voices: false,
            personality: None,
            session_id: None,
        };
        let sent = for_hosted(&state, &params).unwrap();
        assert!(!sent.contains("plainlookingvalue1"), "{sent}");
    }

    #[test]
    fn hosted_speech_is_sent_no_memory_that_stays_on_this_computer() {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let paths = Paths::under(home.path());
        let store = imperium_memory::Store::new(paths.data_dir());
        let saved = store
            .save(imperium_memory::NewEntry {
                name: "archive".into(),
                description: "The archive".into(),
                kind: "project".into(),
                scope: imperium_memory::Scope::Global,
                body: "The archive in Ravenna opens with the blue key.".into(),
                source: "test".into(),
            })
            .unwrap();
        let text = std::fs::read_to_string(&saved.path).unwrap();
        let text = text.replacen("---\n", "---\nshare: local-only\n", 1);
        std::fs::write(&saved.path, text).unwrap();
        let secrets = Arc::new(MemorySecrets::new());
        let state = DaemonState::with_secrets(paths, settings, None, secrets);
        let params = VoiceSpeakParams {
            message_id: "m".into(),
            text: "As noted: the archive in Ravenna opens with the blue key. Goodbye.".into(),
            os_voices: false,
            personality: None,
            session_id: None,
        };
        let sent = for_hosted(&state, &params).unwrap();
        assert!(!sent.contains("Ravenna"), "{sent}");
        assert!(sent.contains("Goodbye"), "{sent}");
    }
}
