//! Speech output, speech consent and the managed speech runtime (protocol 0.131).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

/// What a speech request sends away: a recording, or reply text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum VoiceKind {
    #[default]
    Audio,
    Text,
}

/// Where a speech request is served; `hosted` needs consent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum VoiceLocality {
    Local,
    #[default]
    Hosted,
}

/// `once` is held in memory and used up by the next matching request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum VoiceConsentMode {
    #[default]
    Once,
    Always,
}

/// `voice.target`: where a speech request of this kind would go.
#[derive(Debug)]
pub struct VoiceTarget;

impl Method for VoiceTarget {
    const NAME: &'static str = "voice.target";
    type Params = VoiceTargetParams;
    type Result = VoiceTargetResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceTargetParams {
    pub kind: VoiceKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// `voice.status`: what dictation will use, so a client can refuse before opening the
/// microphone. Read only.
#[derive(Debug)]
pub struct VoiceStatus;

impl Method for VoiceStatus {
    const NAME: &'static str = "voice.status";
    type Params = VoiceStatusParams;
    type Result = VoiceStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceStatusParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// `voice.consent_grant`: the user's own call: allow one endpoint to be sent speech data.
#[derive(Debug)]
pub struct VoiceConsentGrant;

impl Method for VoiceConsentGrant {
    const NAME: &'static str = "voice.consent_grant";
    type Params = VoiceConsentGrantParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceConsentGrantParams {
    pub endpoint: String,
    /// Scheme, host and port; another origin asks again.
    pub origin: String,
    pub kind: VoiceKind,
    pub mode: VoiceConsentMode,
}

/// `voice.consent_list`: the consents kept.
#[derive(Debug)]
pub struct VoiceConsentList;

impl Method for VoiceConsentList {
    const NAME: &'static str = "voice.consent_list";
    type Params = VoiceConsentListParams;
    type Result = VoiceConsentListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceConsentListParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceConsentListResult {
    #[serde(default)]
    pub consents: Vec<VoiceConsent>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceConsent {
    pub endpoint: String,
    pub origin: String,
    pub kind: VoiceKind,
    #[ts(type = "number")]
    #[serde(default)]
    pub granted_ms: u64,
}

/// `voice.consent_revoke`: the user's own call: forget one consent.
#[derive(Debug)]
pub struct VoiceConsentRevoke;

impl Method for VoiceConsentRevoke {
    const NAME: &'static str = "voice.consent_revoke";
    type Params = VoiceConsentRevokeParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceConsentRevokeParams {
    pub endpoint: String,
    pub origin: String,
    pub kind: VoiceKind,
}

/// `voice.speak`: speak a message; the audio arrives as `voice.audio` notifications to the caller only. A new call cancels the caller's previous one.
#[derive(Debug)]
pub struct VoiceSpeak;

impl Method for VoiceSpeak {
    const NAME: &'static str = "voice.speak";
    type Params = VoiceSpeakParams;
    type Result = VoiceSpeakResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceSpeakResult {
    pub speak_id: String,
    pub engine: String,
}

/// `voice.stop`: stop the caller's speech.
#[derive(Debug)]
pub struct VoiceStop;

impl Method for VoiceStop {
    const NAME: &'static str = "voice.stop";
    type Params = VoiceStopParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceStopParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub speak_id: Option<String>,
}

/// `voice.voices`: the voices this computer's engines offer, with the licence each is used under.
/// The operating system's voices are the client's own list. Read only.
#[derive(Debug)]
pub struct VoiceVoices;

impl Method for VoiceVoices {
    const NAME: &'static str = "voice.voices";
    type Params = VoiceVoicesParams;
    type Result = VoiceVoicesResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceVoicesParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceVoicesResult {
    #[serde(default)]
    pub voices: Vec<VoiceOffer>,
    /// Whether the Kokoro engine is set up, so its voices can speak now.
    #[serde(default)]
    pub kokoro_ready: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VoiceOffer {
    /// The value `voice.speak.voice` takes.
    pub id: String,
    pub engine: String,
    /// SPDX identifier.
    pub license: String,
    pub attribution: String,
}

/// The notification carrying [`VoiceAudio`].
pub const VOICE_AUDIO: &str = "voice.audio";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// `runtime.whisper_status`: the managed `whisper-server` install.
#[derive(Debug)]
pub struct RuntimeWhisperStatus;

impl Method for RuntimeWhisperStatus {
    const NAME: &'static str = "runtime.whisper_status";
    type Params = RuntimeWhisperParams;
    type Result = RuntimeWhisperResult;
}

/// `runtime.whisper_install`: the user's own call: install a pinned, hash-checked release.
#[derive(Debug)]
pub struct RuntimeWhisperInstall;

impl Method for RuntimeWhisperInstall {
    const NAME: &'static str = "runtime.whisper_install";
    type Params = RuntimeWhisperInstallParams;
    type Result = RuntimeWhisperResult;
}

/// `runtime.whisper_update`: the user's own call: update the managed install.
#[derive(Debug)]
pub struct RuntimeWhisperUpdate;

impl Method for RuntimeWhisperUpdate {
    const NAME: &'static str = "runtime.whisper_update";
    type Params = RuntimeWhisperInstallParams;
    type Result = RuntimeWhisperResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeWhisperParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuntimeWhisperInstallParams {
    /// False only reports the source and size; nothing is fetched.
    #[serde(default)]
    pub approved: bool,
    /// A speech model of the catalogue to install instead of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
}

/// A whisper model of the licence catalogue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// A local voice server as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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
