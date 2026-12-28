//! Speech output, speech consent and the managed speech runtime (protocol 0.131).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

wire_copy!(
    /// What a speech request sends away: a recording, or reply text.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum VoiceKind {
        #[default]
        Audio,
        Text,
    }
);

wire_copy!(
    /// Where a speech request is served; `hosted` needs consent.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum VoiceLocality {
        Local,
        #[default]
        Hosted,
    }
);

wire_copy!(
    /// `once` is held in memory and used up by the next matching request.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum VoiceConsentMode {
        #[default]
        Once,
        Always,
    }
);

method!(
    /// `voice.target`: where a speech request of this kind would go.
    pub VoiceTarget("voice.target"): VoiceTargetParams => VoiceTargetResult
);

wire_default!(
    pub struct VoiceTargetParams {
        pub kind: VoiceKind,
    }
);

wire_default!(
    pub struct VoiceTargetResult {
        pub target: VoiceLocality,
        /// The `[endpoints]` id, for a configured endpoint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub endpoint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub host: Option<String>,
        #[serde(default)]
        pub consented: bool,
    }
);

method!(
    /// `voice.status`: what dictation will use, so a client can refuse before opening the
    /// microphone. Read only.
    pub VoiceStatus("voice.status"): VoiceStatusParams => VoiceStatusResult
);

wire_default!(
    pub struct VoiceStatusParams {}
);

wire_default!(
    pub struct VoiceStatusResult {
        /// `voice.language`: a language tag, or `auto`.
        pub language: String,
        /// The model that transcribes (a file name for local transcription).
        pub model: String,
        /// The local model only knows English; never true for a hosted service.
        pub english_only: bool,
        /// Whether provisional text is asked for while recording.
        pub partials: bool,
    }
);

method!(
    /// `voice.consent_grant`: the user's own call: allow one endpoint to be sent speech data.
    pub VoiceConsentGrant("voice.consent_grant"): VoiceConsentGrantParams => Accepted
);

wire_default!(
    pub struct VoiceConsentGrantParams {
        pub endpoint: String,
        /// Scheme, host and port; another origin asks again.
        pub origin: String,
        pub kind: VoiceKind,
        pub mode: VoiceConsentMode,
    }
);

method!(
    /// `voice.consent_list`: the consents kept.
    pub VoiceConsentList("voice.consent_list"): VoiceConsentListParams => VoiceConsentListResult
);

wire_default!(
    pub struct VoiceConsentListParams {}
);

wire_default!(
    pub struct VoiceConsentListResult {
        #[serde(default)]
        pub consents: Vec<VoiceConsent>,
    }
);

wire_default!(
    pub struct VoiceConsent {
        pub endpoint: String,
        pub origin: String,
        pub kind: VoiceKind,
        #[ts(type = "number")]
        #[serde(default)]
        pub granted_ms: u64,
    }
);

method!(
    /// `voice.consent_revoke`: the user's own call: forget one consent.
    pub VoiceConsentRevoke("voice.consent_revoke"): VoiceConsentRevokeParams => Accepted
);

wire_default!(
    pub struct VoiceConsentRevokeParams {
        pub endpoint: String,
        pub origin: String,
        pub kind: VoiceKind,
    }
);

method!(
    /// `voice.speak`: speak a message; the audio arrives as `voice.audio` notifications to the caller only. A new call cancels the caller's previous one.
    pub VoiceSpeak("voice.speak"): VoiceSpeakParams => VoiceSpeakResult
);

wire_default!(
    pub struct VoiceSpeakParams {
        pub message_id: String,
        pub text: String,
        /// Whether the client can speak with the operating system's voices.
        #[serde(default)]
        pub os_voices: bool,
        /// Preview another personality's voice profile.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub personality: Option<String>,
        /// The session the text is from: a labelled one is never sent to hosted speech.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub session_id: Option<String>,
    }
);

wire_default!(
    pub struct VoiceSpeakResult {
        pub speak_id: String,
        pub engine: String,
    }
);

method!(
    /// `voice.stop`: stop the caller's speech.
    pub VoiceStop("voice.stop"): VoiceStopParams => Accepted
);

wire_default!(
    pub struct VoiceStopParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub speak_id: Option<String>,
    }
);

method!(
    /// `voice.voices`: the voices this computer's engines offer, with the licence each is used under.
    /// The operating system's voices are the client's own list. Read only.
    pub VoiceVoices("voice.voices"): VoiceVoicesParams => VoiceVoicesResult
);

wire_default!(
    pub struct VoiceVoicesParams {}
);

wire_default!(
    pub struct VoiceVoicesResult {
        #[serde(default)]
        pub voices: Vec<VoiceOffer>,
        /// Whether the Kokoro engine is set up, so its voices can speak now.
        #[serde(default)]
        pub kokoro_ready: bool,
    }
);

wire_default!(
    pub struct VoiceOffer {
        /// The value `voice.speak.voice` takes.
        pub id: String,
        pub engine: String,
        /// SPDX identifier.
        pub license: String,
        pub attribution: String,
    }
);

/// The notification carrying [`VoiceAudio`].
pub const VOICE_AUDIO: &str = "voice.audio";

wire_default!(
    pub struct VoiceAudio {
        pub speak_id: String,
        /// With `text`: the voice, and rate and pitch in percent, a personality's profile asks of the
        /// client's own voices. Absent keeps the client's settings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub voice: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub rate_percent: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub pitch_percent: Option<u32>,
        #[ts(type = "number")]
        #[serde(default)]
        pub seq: u64,
        /// Base64 audio of `mime`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub audio: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub mime: Option<String>,
        /// A sentence for the client's own OS voice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub text: Option<String>,
        #[serde(default)]
        pub done: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub error: Option<String>,
    }
);

method!(
    /// `runtime.whisper_status`: the managed `whisper-server` install.
    pub RuntimeWhisperStatus("runtime.whisper_status"): RuntimeWhisperParams => RuntimeWhisperResult
);

method!(
    /// `runtime.whisper_install`: the user's own call: install a pinned, hash-checked release.
    pub RuntimeWhisperInstall("runtime.whisper_install"): RuntimeWhisperInstallParams => RuntimeWhisperResult
);

method!(
    /// `runtime.whisper_update`: the user's own call: update the managed install.
    pub RuntimeWhisperUpdate("runtime.whisper_update"): RuntimeWhisperInstallParams => RuntimeWhisperResult
);

wire_default!(
    pub struct RuntimeWhisperParams {}
);

wire_default!(
    pub struct RuntimeWhisperInstallParams {
        /// False only reports the source and size; nothing is fetched.
        #[serde(default)]
        pub approved: bool,
        /// A speech model of the catalogue to install instead of the server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub model: Option<String>,
    }
);

wire_default!(
    /// A whisper model of the licence catalogue.
    pub struct SpeechModelRow {
        pub id: String,
        pub source: String,
        pub sha256: String,
        pub installed: bool,
        /// Where it is, once installed: the value for `voice.local.model`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub path: Option<String>,
    }
);

wire_default!(
    /// A local voice server as it is now.
    pub struct VoiceServerRow {
        /// `speech` (whisper) or `kokoro`.
        pub server: String,
        /// `stopped`, `starting` or `running`.
        pub state: String,
        #[ts(type = "number")]
        pub memory_bytes: u64,
        /// `gpu`, `cpu`, or empty while stopped.
        pub device: String,
    }
);

wire_default!(
    pub struct RuntimeWhisperResult {
        /// The installed version.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub installed: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub available: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub source: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null")]
        pub bytes: Option<u64>,
        /// The binary in use.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub binary: Option<String>,
        /// Why this platform has no release asset.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub unsupported: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(optional, as = "Option<Vec<SpeechModelRow>>")]
        pub models: Vec<SpeechModelRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(optional, as = "Option<Vec<VoiceServerRow>>")]
        pub servers: Vec<VoiceServerRow>,
    }
);
