//! Push notifications to paired phones through the relay. A phone tells the computer its push
//! handle over their end-to-end channel; the handles and a counter live in the signed state
//! file, and each phone's push key in the secret store. A title is sent only to a phone that
//! asked for titles, sealed so that only that phone can read it.

use std::sync::PoisonError;

use imperium_api::encoding::hex;
use imperium_config::{SecretName, seal_push};
use imperium_protocol::jsonrpc::Notification;
use imperium_remote_proto::control::{PushKind, PushRequest};
use imperium_remote_proto::keys::RelaySigningKey;
use imperium_remote_proto::random_bytes;

use super::{PushTarget, read_state, save_state, secret_named};
use crate::DaemonState;

/// The message a phone sends to register or remove its handle. It never reaches the RPC layer.
const HANDLE_METHOD: &str = "relay.push_handle";

/// The key `device` opens sealed titles with, made on first use.
pub(crate) fn key(state: &DaemonState, device: &str) -> Option<[u8; 32]> {
    let name = SecretName::internal_owned(format!("imperium.remote.push.{device}"))?;
    secret_named(state.secrets().as_ref(), &name, true)
        .ok()
        .flatten()
}

/// Handles `message` from `device` when it is its handle message, and says whether it was one.
pub(crate) fn take_handle(state: &DaemonState, device: &str, message: &str) -> bool {
    if !message.contains(HANDLE_METHOD) {
        return false;
    }
    let Ok(message) = serde_json::from_str::<serde_json::Value>(message) else {
        return false;
    };
    if message["method"] != HANDLE_METHOD {
        return false;
    }
    let params = &message["params"];
    let handle = params["handle"]
        .as_str()
        .filter(|handle| unhex16(handle).is_some());
    // No titles unless the phone asks for them.
    let target = handle.map(|handle| PushTarget {
        handle: handle.to_string(),
        titles: params["titles"].as_bool() == Some(true),
    });
    set_target(state, device, target);
    true
}

fn unhex16(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(text, 16).ok().map(u128::to_be_bytes)
}

fn set_target(state: &DaemonState, device: &str, target: Option<PushTarget>) {
    let remote = state.remote();
    let _writing = remote
        .writing
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let secrets = state.secrets().as_ref();
    let Some(mut file) = read_state(state.data_dir(), secrets) else {
        return;
    };
    match target {
        Some(target) => file.push.insert(device.to_string(), target),
        None => file.push.remove(device),
    };
    if let Err(error) = save_state(state.data_dir(), secrets, file) {
        tracing::error!(%error, "a phone's push handle could not be kept");
    }
}

/// The next counter for a sealed title, kept in the state file before it is used. The clock
/// keeps it rising even if the file is lost.
fn next_counter(state: &DaemonState) -> Option<u64> {
    let remote = state.remote();
    let _writing = remote
        .writing
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let secrets = state.secrets().as_ref();
    let mut file = read_state(state.data_dir(), secrets)?;
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0));
    file.push_counter = clock.max(file.push_counter.saturating_add(1));
    let counter = file.push_counter;
    save_state(state.data_dir(), secrets, file).ok()?;
    Some(counter)
}

/// The push requests an announcement causes: one per paired phone with a handle, for an approval
/// that waits. None while remote access is off.
pub(crate) fn requests(
    state: &DaemonState,
    daemon: &RelaySigningKey,
    announced: &Notification,
) -> Vec<PushRequest> {
    if announced.method != imperium_protocol::methods::APPROVAL_REQUESTED || !super::enabled(state)
    {
        return Vec::new();
    }
    let Some(file) = read_state(state.data_dir(), state.secrets().as_ref()) else {
        return Vec::new();
    };
    let title = announced.params["summary"]
        .as_str()
        .and_then(|summary| summary.lines().next())
        .unwrap_or("Approval needed");
    let paired = state.devices().list();
    file.push
        .iter()
        .filter(|(device, _)| paired.iter().any(|known| known.id == **device))
        .filter_map(|(device, target)| {
            let handle = unhex16(&target.handle)?;
            let sealed = if target.titles {
                seal_push(&key(state, device)?, &handle, next_counter(state)?, title)?
            } else {
                Vec::new()
            };
            PushRequest::sign(daemon, handle, PushKind::Alert, random_bytes(), sealed).ok()
        })
        .collect()
}

/// The notice that gives a phone its push key, over the channel only it can read.
pub(crate) fn key_notice(state: &DaemonState, device: &str) -> Option<String> {
    let key = hex(&key(state, device)?);
    Some(
        serde_json::json!({
            "jsonrpc": "2.0",
            "method": "relay.push_key",
            "params": { "key": key },
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use imperium_config::{MemorySecrets, Paths, open_push};
    use imperium_protocol::jsonrpc::Notification;
    use imperium_remote_proto::keys::RelaySigningKey;

    use crate::DaemonState;

    #[test]
    fn nothing_is_sent_without_a_handle_or_when_off_and_titles_only_when_asked() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        state
            .remote()
            .set_relay_for_tests("relay.test", "ws://127.0.0.1:1");
        let write = |on| {
            let secrets = state.secrets().as_ref();
            super::super::write_state(state.data_dir(), secrets, on, "relay.test").unwrap();
        };
        write(true);
        let device = state.devices().pair_for_tests(&"ab".repeat(32));
        let daemon = RelaySigningKey::generate();
        let announced = Notification::new(
            "approval.requested",
            serde_json::json!({ "summary": "Run it" }),
        );
        let requests = || super::requests(&state, &daemon, &announced);
        assert!(requests().is_empty(), "no handle");

        let handle = "0a".repeat(16);
        let register = |titles: bool| {
            let message = serde_json::json!({
                "jsonrpc": "2.0",
                "method": "relay.push_handle",
                "params": { "handle": handle, "titles": titles },
            });
            assert!(super::take_handle(&state, &device, &message.to_string()));
        };
        register(false);
        assert!(requests()[0].sealed().is_empty(), "no titles");
        register(true);
        let key = super::key(&state, &device).unwrap();
        let first = requests();
        let opened = open_push(&key, &[10; 16], 0, first[0].sealed()).unwrap();
        assert_eq!(opened.title, "Run it");
        let next = requests();
        assert!(open_push(&key, &[10; 16], opened.counter, next[0].sealed()).is_some());
        write(false);
        assert!(requests().is_empty(), "remote off");
    }

    #[test]
    fn a_handle_is_exactly_32_hex_digits() {
        assert_eq!(super::unhex16(&"0a".repeat(16)), Some([10; 16]));
        for bad in ["", "0a", &"g".repeat(32), &format!("+{}", "0".repeat(31))] {
            assert!(super::unhex16(bad).is_none(), "{bad}");
        }
    }
}
