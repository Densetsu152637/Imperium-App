//! The one gate for speech that leaves the machine: a hosted speech request needs a consent the
//! user recorded for that endpoint, origin and kind (audio or text). The record is a daemon-owned
//! file in the data folder ([`VOICE_CONSENT_FILE`], protected from tools), never a setting; `once`
//! grants live in memory and are used by the next matching request. Loopback endpoints and local
//! engines never need one. The daemon never prompts: it refuses with `VOICE_CONSENT_REQUIRED`
//! and the app asks, after something the user did.

use crate::state::DaemonState;
use crate::state::protect::VOICE_CONSENT_FILE;
use imperium_config::VoiceTranscription;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    VoiceConsent, VoiceConsentGrantParams, VoiceConsentMode, VoiceConsentRevokeParams, VoiceKind,
    VoiceLocality, VoiceTargetResult,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What a consent is for: data folder, endpoint id, origin, kind.
type Key = (PathBuf, String, String, &'static str);

#[derive(Default)]
struct Memory {
    once: HashSet<Key>,
    noticed: HashSet<Key>,
}

/// `once` grants and which refusals were already logged; also orders writes of the file.
static MEMORY: Mutex<Option<Memory>> = Mutex::new(None);

fn memory<T>(act: impl FnOnce(&mut Memory) -> T) -> T {
    let mut guard = MEMORY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    act(guard.get_or_insert_with(Memory::default))
}

fn kind_name(kind: VoiceKind) -> &'static str {
    match kind {
        VoiceKind::Audio => "audio",
        VoiceKind::Text => "text",
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Record {
    #[serde(default)]
    consents: Vec<VoiceConsent>,
}

/// The `always` consents. A missing or unreadable file means none.
pub(crate) fn list(data: &Path) -> Vec<VoiceConsent> {
    std::fs::read(data.join(VOICE_CONSENT_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
        .map(|record| record.consents)
        .unwrap_or_default()
}

fn write(data: &Path, consents: Vec<VoiceConsent>) -> Result<(), ErrorObject> {
    let failed = |error: std::io::Error| {
        ErrorObject::new(
            codes::INTERNAL_ERROR,
            format!("the voice consent record could not be saved: {error}"),
        )
    };
    let bytes =
        serde_json::to_vec_pretty(&Record { consents }).map_err(|error| failed(error.into()))?;
    let path = data.join(VOICE_CONSENT_FILE);
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, bytes).map_err(failed)?;
    std::fs::rename(&temporary, &path).map_err(failed)
}

/// `scheme://host:port` of a base URL: what a consent is bound to.
pub(crate) fn origin_of(base_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    Some(format!(
        "{}://{}:{}",
        url.scheme(),
        url.host_str()?.to_ascii_lowercase(),
        url.port_or_known_default()?
    ))
}

/// The pinned addresses of a base URL that is on this machine: a literal loopback address, or
/// `localhost` resolving only to loopback. `None` for everything else, and for a URL with
/// credentials in it.
fn loopback(base_url: &str) -> Option<(String, Vec<SocketAddr>)> {
    let url = reqwest::Url::parse(base_url).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let port = url.port_or_known_default()?;
    let host = url.host_str()?.to_string();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let addresses: Vec<SocketAddr> = match bare.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => {
            let name = bare.trim_end_matches('.').to_ascii_lowercase();
            if name != "localhost" && !name.ends_with(".localhost") {
                return None;
            }
            (name.as_str(), port).to_socket_addrs().ok()?.collect()
        }
    };
    let all_local = !addresses.is_empty() && addresses.iter().all(|one| one.ip().is_loopback());
    all_local.then_some((host, addresses))
}

/// A client that follows no redirect and uses no proxy, so what was consented to is where the
/// request goes.
fn client(pinned: Option<(String, Vec<SocketAddr>)>) -> Result<reqwest::Client, ErrorObject> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    if let Some((host, addresses)) = pinned {
        builder = builder.resolve_to_addrs(&host, &addresses);
    }
    builder
        .build()
        .map_err(|_| ErrorObject::new(codes::INTERNAL_ERROR, "the speech client could not be made"))
}

/// The gate. Every hosted speech request (`voice.transcribe`, `voice.speak`) goes through here,
/// with the endpoint as configured now, and sends only with the client it returns.
pub(crate) fn gate(
    data: &Path,
    endpoint: &str,
    base_url: &str,
    kind: VoiceKind,
) -> Result<reqwest::Client, ErrorObject> {
    if let Some(pinned) = loopback(base_url) {
        return client(Some(pinned));
    }
    let origin = origin_of(base_url).ok_or_else(|| {
        ErrorObject::new(
            codes::INVALID_PARAMS,
            "the speech endpoint's URL is not valid",
        )
    })?;
    let key: Key = (
        data.to_path_buf(),
        endpoint.to_string(),
        origin.clone(),
        kind_name(kind),
    );
    let always = list(data)
        .iter()
        .any(|one| one.endpoint == endpoint && one.origin == origin && one.kind == kind);
    if always || memory(|memory| memory.once.remove(&key)) {
        return client(None);
    }
    if memory(|memory| memory.noticed.insert(key)) {
        tracing::warn!(
            %origin,
            kind = kind_name(kind),
            "a speech request was refused: the user has not allowed this endpoint"
        );
    }
    Err(ErrorObject::new(
        codes::VOICE_CONSENT_REQUIRED,
        format!(
            "sending {} to {origin} needs your consent",
            match kind {
                VoiceKind::Audio => "audio",
                VoiceKind::Text => "reply text",
            }
        ),
    ))
}

fn checked(endpoint: &str, origin: &str) -> Result<String, ErrorObject> {
    match origin_of(origin) {
        Some(origin) if !endpoint.is_empty() => Ok(origin),
        _ => Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            "a consent needs an endpoint and its origin",
        )),
    }
}

/// `voice.consent_grant`; the caller has checked that it is the user.
pub(crate) fn grant(data: &Path, params: &VoiceConsentGrantParams) -> Result<(), ErrorObject> {
    let origin = checked(&params.endpoint, &params.origin)?;
    let key: Key = (
        data.to_path_buf(),
        params.endpoint.clone(),
        origin.clone(),
        kind_name(params.kind),
    );
    if params.mode == VoiceConsentMode::Once {
        memory(|memory| memory.once.insert(key));
        return Ok(());
    }
    memory(|_| {
        let mut consents = list(data);
        consents.retain(|one| {
            !(one.endpoint == params.endpoint && one.origin == origin && one.kind == params.kind)
        });
        consents.push(VoiceConsent {
            endpoint: params.endpoint.clone(),
            origin,
            kind: params.kind,
            granted_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis() as u64)
                .unwrap_or_default(),
        });
        write(data, consents)
    })
}

/// `voice.consent_revoke`: the next request asks again.
pub(crate) fn revoke(data: &Path, params: &VoiceConsentRevokeParams) -> Result<(), ErrorObject> {
    let origin = checked(&params.endpoint, &params.origin)?;
    memory(|memory| {
        let key: Key = (
            data.to_path_buf(),
            params.endpoint.clone(),
            origin.clone(),
            kind_name(params.kind),
        );
        memory.once.remove(&key);
        memory.noticed.remove(&key);
        let mut consents = list(data);
        consents.retain(|one| {
            !(one.endpoint == params.endpoint && one.origin == origin && one.kind == params.kind)
        });
        write(data, consents)
    })
}

/// The answer for a hosted endpoint: its id and origin (`host`), and whether it is allowed now.
/// A loopback one is local.
fn describe(data: &Path, endpoint: &str, base_url: &str, kind: VoiceKind) -> VoiceTargetResult {
    let origin = origin_of(base_url);
    let local = loopback(base_url).is_some();
    let consented = local
        || list(data).iter().any(|one| {
            one.endpoint == endpoint && Some(&one.origin) == origin.as_ref() && one.kind == kind
        });
    VoiceTargetResult {
        target: if local {
            VoiceLocality::Local
        } else {
            VoiceLocality::Hosted
        },
        endpoint: Some(endpoint.to_string()),
        host: origin,
        consented,
    }
}

/// `voice.target`: where the next speech request of `kind` would go. With no hosted endpoint set
/// up, audio answers `hosted` without one (the request itself says it is not set up).
pub(crate) fn target(state: &DaemonState, kind: VoiceKind) -> VoiceTargetResult {
    let settings = state.settings();
    let on_machine = VoiceTargetResult {
        target: VoiceLocality::Local,
        endpoint: None,
        host: None,
        consented: true,
    };
    let media = state.media_backends();
    let found = match kind {
        VoiceKind::Audio => {
            if crate::voice::runs_locally(&settings) {
                return on_machine;
            }
            media
                .as_ref()
                .and_then(|media| media.transcription.as_ref())
                .zip(settings.media.transcription.as_ref())
                .map(|(service, named)| (named.endpoint.clone(), service.base_url.clone()))
        }
        VoiceKind::Text => {
            // Only the engine the user names is hosted; `auto` never picks it.
            if settings.voice.speak.engine != imperium_config::VoiceEngine::Hosted {
                return on_machine;
            }
            media
                .as_ref()
                .and_then(|media| media.speech.as_ref())
                .zip(settings.media.speech.as_ref())
                .and_then(|(speech, named)| {
                    Some((named.endpoint.clone(), speech.base_url()?.to_owned()))
                })
        }
    };
    match found {
        Some((endpoint, base_url)) => describe(state.data_dir(), &endpoint, &base_url, kind),
        None => VoiceTargetResult::default(),
    }
}

#[cfg(test)]
#[path = "voice_consent_tests.rs"]
mod tests;
