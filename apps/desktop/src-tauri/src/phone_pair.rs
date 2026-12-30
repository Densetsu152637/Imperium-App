//! Pairing a phone from Settings (docs/15-mobile-and-remote.md): the one place the desktop app
//! asks the daemon for a pairing link.
//!
//! The link holds the one-time secret that pairs a phone, so no general call can fetch it
//! (`phone.pair` is not in `runtime_call.rs`). This command is callable only from the app's own
//! windows (`plugin_approval::own_window`, and the access control list), only for the daemon on
//! this computer's local socket, never with a loader or WebView2 override in the app's
//! environment, and only for the scopes the panel offers: `interact`, system trust, another
//! address and a new certificate stay with `imperium phone pair`. Nothing here is logged or
//! stored, and no error carries the daemon's answer.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_phone_link::{
    PairAddress, PairingError, SCOPES_MINOR, ignores_scopes, pair_address, pairing_link,
    pairing_offers,
};
use imperium_protocol::ProtocolVersion;
use imperium_protocol::methods::{
    ConfigDescribe, ConfigDescribeParams, Method, PhonePair, PhonePairResult,
};
use qrcodegen::{QrCode, QrCodeEcc};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Runtime, WebviewWindow};

use crate::plugin_approval::{Guard, ask, connect, own_window};
use crate::runtime_call::attached_daemon_is_local;

/// How long each call to the daemon may take.
const LIMIT: Duration = Duration::from_secs(15);
/// The scopes this command may ask for.
const GRANTABLE: [&str; 3] = ["read", "approve", "resume"];
/// The setting that holds the address phones are told.
const PUBLIC_URL: &str = "phone.public_url";

/// What the webview draws. It holds the one-time secret.
#[derive(Serialize)]
pub struct PairLink {
    link: String,
    expires_in_s: u64,
    /// The rows of the QR code of `link`: `true` is a dark module.
    modules: Vec<Vec<bool>>,
}

impl std::fmt::Debug for PairLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairLink(<redacted>)")
    }
}

/// Why the call is refused before anything is asked of the daemon.
fn refusal(window: &str, guard: &Guard, scopes: &[String]) -> Result<(), String> {
    if !own_window(window) {
        return Err("a phone is paired only from the app's own windows".into());
    }
    if let Some(variable) = guard.refused() {
        return Err(format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it. Nothing was sent."
        ));
    }
    if !scopes
        .iter()
        .all(|scope| GRANTABLE.contains(&scope.as_str()))
    {
        return Err(
            "this panel pairs a phone only to read, approve and resume: use imperium phone pair \
             for more"
                .into(),
        );
    }
    Ok(())
}

/// Why nothing is asked of a daemon that drops `scopes`: it would grant its own default set,
/// which may hold more than what the panel says the phone may do, also with its box unticked.
fn old_daemon(protocol: ProtocolVersion) -> Result<(), String> {
    if ignores_scopes(protocol) {
        return Err(format!(
            "The running Imperium Core speaks protocol {}.{}, older than 0.{SCOPES_MINOR}, and \
             could give the phone more than this panel says: restart Imperium Core, then try \
             again.",
            protocol.major, protocol.minor
        ));
    }
    Ok(())
}

/// The parameters of `phone.pair`: no scopes leaves the daemon's default, read and approve.
fn pair_params(scopes: Vec<String>) -> Value {
    // `noise` asks the daemon for what a Noise pairing link needs (see its `phone.pair`).
    let mut params = json!({"noise": true});
    if !scopes.is_empty() {
        params["scopes"] = scopes.into();
    }
    params
}

/// Why there is no code, naming the setting to change.
fn sentence(error: &PairingError) -> String {
    match error {
        PairingError::BadAddress => format!(
            "The saved phone address ({PUBLIC_URL}) is invalid. In Settings > Self-hosting > \
             Phone over your own network, clear 'Phone address for pairing' or enter \
             wss://<host> or wss://<host>:<port>. Then try pairing again."
        ),
        PairingError::ListenerOff => "Turn on 'Use my devices away from home' on Devices, or, to \
             pair over your own network, set phone.bind, restart Imperium Core, then try again."
            .into(),
        PairingError::ListenerNoTls | PairingError::NoKey => "The phone listener does not serve \
             TLS, so the phone app cannot use it: turn on phone.allow_lan, restart Imperium \
             Core, then try again. Behind tailscale serve, use imperium phone pair --qr --trust \
             system."
            .into(),
        PairingError::Unreachable { url } => format!(
            "The phone listener's own address ({url}) is not one a phone can reach: set \
             {PUBLIC_URL} to this computer's address."
        ),
        PairingError::NoOffer => "Imperium Core did not send the keys a pairing link needs: \
             restart it, then try again."
            .into(),
        other => format!("No pairing link could be made: {other}."),
    }
}

/// The address saved for phones, when one is.
fn saved_address(public_url: Option<&str>) -> Result<Option<PairAddress>, String> {
    public_url
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(|url| pair_address(url, false).map_err(|error| sentence(&error)))
        .transpose()
}

/// The rows of the QR code of `text`, without a border.
fn qr_modules(text: &str) -> Result<Vec<Vec<bool>>, String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Low)
        .map_err(|_| "the pairing link does not fit in a QR code".to_string())?;
    Ok((0..code.size())
        .map(|y| (0..code.size()).map(|x| code.get_module(x, y)).collect())
        .collect())
}

/// The link for the daemon's answer to `phone.pair`, at Unix time `now`.
fn answer_link(answer: Value, address: Option<PairAddress>, now: u64) -> Result<PairLink, String> {
    let (offer, relay) = pairing_offers(&answer);
    // Its own words: a decoding error may quote the answer.
    let result: PhonePairResult = serde_json::from_value(answer)
        .map_err(|_| "Imperium Core's answer could not be read: restart it, then try again.")?;
    let link = pairing_link(&result, address, false, offer, relay, now).map_err(|error| {
        match error {
            // A saved address was given, so only the missing listener explains no key.
            PairingError::NoKey if result.url.is_none() => sentence(&PairingError::ListenerOff),
            error => sentence(&error),
        }
    })?;
    let modules = qr_modules(&link)?;
    Ok(PairLink {
        link,
        expires_in_s: result.pairing.expires_in_s,
        modules,
    })
}

async fn flow(version: String, scopes: Vec<String>) -> Result<PairLink, String> {
    let mut client = connect(version).await?;
    old_daemon(client.daemon().protocol)?;
    let settings = ask::<ConfigDescribe>(&mut client, ConfigDescribeParams {}, LIMIT).await?;
    let public_url = settings
        .entries
        .iter()
        .find(|entry| entry.key == PUBLIC_URL)
        .and_then(|entry| entry.value.as_str());
    // A bad address is found before a code is made.
    let address = saved_address(public_url)?;
    let params = pair_params(scopes);
    let answer = tokio::time::timeout(LIMIT, client.call_value(PhonePair::NAME, params))
        .await
        .map_err(|_| format!("{} did not answer in time", PhonePair::NAME))?
        .map_err(|error| error.to_string())?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    answer_link(answer, address, now)
}

/// Makes a pairing link for the panel: `scopes` is empty for the default (read and approve),
/// else from read, approve and resume.
#[tauri::command]
pub async fn phone_pair_link<R: Runtime>(
    window: WebviewWindow<R>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    scopes: Vec<String>,
    daemon: String,
) -> Result<PairLink, String> {
    refusal(window.label(), &guard, &scopes)?;
    attached_daemon_is_local(&window, &daemon)?;
    flow(app.package_info().version.to_string(), scopes).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn answer(url: Option<&str>, tls: bool) -> Value {
        let mut answer = json!({
            "pairing": {"code": "40718253", "expires_in_s": 120},
            "noise_key": "01".repeat(32),
            "pair_secret": "5e".repeat(32),
        });
        if let Some(url) = url {
            answer["url"] = url.into();
        }
        if tls {
            answer["spki_sha256"] = "0123456789abcdef".repeat(4).into();
        }
        answer
    }

    fn scopes(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn another_window_an_override_and_more_scopes_are_refused() {
        let clean = Guard::from_names(["PATH"]);
        for window in ["main", "panel-settings"] {
            assert_eq!(refusal(window, &clean, &[]), Ok(()));
            let resume = scopes(&["read", "approve", "resume"]);
            assert_eq!(refusal(window, &clean, &resume), Ok(()));
        }
        for window in ["mod-frame", "panel-", ""] {
            let refused = refusal(window, &clean, &[]).unwrap_err();
            assert!(refused.contains("own windows"), "{refused}");
        }
        let preloaded = Guard::from_names(["LD_PRELOAD"]);
        let refused = refusal("main", &preloaded, &[]).unwrap_err();
        assert!(refused.contains("LD_PRELOAD"), "{refused}");
        for asked in [&["read", "interact"][..], &["read", "admin"], &[""]] {
            let refused = refusal("main", &clean, &scopes(asked)).unwrap_err();
            assert!(refused.contains("read, approve and resume"), "{refused}");
        }
    }

    #[test]
    fn a_daemon_that_drops_scopes_is_not_asked_to_pair() {
        let version = |major, minor| ProtocolVersion { major, minor };
        let refused = old_daemon(version(0, 130)).unwrap_err();
        assert!(refused.contains("0.130"), "{refused}");
        assert!(refused.contains("restart Imperium Core"), "{refused}");
        assert_eq!(old_daemon(version(0, 131)), Ok(()));
        assert_eq!(old_daemon(version(1, 0)), Ok(()));
    }

    #[test]
    fn the_request_asks_for_a_noise_link_and_only_the_named_scopes() {
        assert_eq!(pair_params(Vec::new()), json!({"noise": true}));
        assert_eq!(
            pair_params(scopes(&["read", "approve", "resume"])),
            json!({"noise": true, "scopes": ["read", "approve", "resume"]})
        );
    }

    #[test]
    fn the_answer_is_the_shared_link_and_its_qr_code() {
        let answer = answer(Some("https://192.168.1.5:9443/"), true);
        let (offer, relay) = pairing_offers(&answer);
        let result: PhonePairResult = serde_json::from_value(answer.clone()).unwrap();
        let expected = pairing_link(&result, None, false, offer, relay, NOW).unwrap();
        let shown = answer_link(answer, None, NOW).unwrap();
        assert_eq!(shown.link, expected);
        assert_eq!(shown.expires_in_s, 120);
        let code = QrCode::encode_text(&expected, QrCodeEcc::Low).unwrap();
        assert_eq!(shown.modules.len(), usize::try_from(code.size()).unwrap());
        for (y, row) in (0..).zip(&shown.modules) {
            assert_eq!(row.len(), shown.modules.len());
            for (x, dark) in (0..).zip(row) {
                assert_eq!(*dark, code.get_module(x, y), "{x},{y}");
            }
        }
        assert_eq!(format!("{shown:?}"), "PairLink(<redacted>)");
    }

    #[test]
    fn each_reason_names_the_setting_and_repeats_no_secret() {
        let saved = saved_address(Some(" wss://pc.example.net ")).unwrap();
        assert!(saved.is_some());
        let mut broken = answer(None, true);
        broken["pairing"] = json!("5e".repeat(32));
        let mut no_keys = answer(Some("https://192.168.1.5:9443/"), true);
        no_keys.as_object_mut().unwrap().remove("noise_key");
        let errors = [
            (answer(None, false), None, "phone.bind"),
            (answer(None, false), saved.clone(), "phone.bind"),
            (
                answer(Some("http://127.0.0.1:7681/"), false),
                None,
                "phone.allow_lan",
            ),
            (
                answer(Some("http://127.0.0.1:7681/"), false),
                saved,
                "phone.allow_lan",
            ),
            (
                answer(Some("https://127.0.0.1:9443/"), true),
                None,
                "phone.public_url",
            ),
            (no_keys, None, "restart it"),
            (broken, None, "could not be read"),
        ]
        .map(|(answer, address, names)| (answer_link(answer, address, NOW).unwrap_err(), names));
        let bad = saved_address(Some(&format!("ws://{}", "5e".repeat(32)))).unwrap_err();
        assert!(bad.contains("Self-hosting"), "{bad}");
        assert!(bad.contains("clear 'Phone address for pairing'"), "{bad}");
        for (error, names) in errors.into_iter().chain([(bad, "phone.public_url")]) {
            assert!(error.contains(names), "{names}: {error}");
            for secret in ["5e5e5e", "40718253", "imperium-pair:"] {
                assert!(!error.contains(secret), "{error}");
            }
        }
    }
}
