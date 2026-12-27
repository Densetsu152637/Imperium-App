//! Native desktop relay for authenticated remote daemon connections.
//! IPC identifies a connection by its renderer window and opaque attempt ID. Credentials never
//! cross IPC. Ownership of the subscription, lease and optional SSH child ends together.

mod connect;
mod records;
#[cfg(unix)]
mod ssh;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_client::{Caller, ClientError, Notifications};
use imperium_protocol::jsonrpc::{ErrorObject, Notification};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager as _, Runtime, State, WebviewWindow, ipc::Channel};
use tokio::sync::watch;

use self::connect::{CONNECT_TIMEOUT, Connection, checked_value};
use self::records::ServerProfile;

const CLOSED: &str = "The server connection has closed.";
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const UNAVAILABLE: i32 = -32000;

#[derive(Clone, Default)]
pub(crate) struct RemoteServers(Arc<Mutex<HashMap<String, Option<Slot>>>>);

struct Slot {
    handle: String,
    closed: watch::Sender<()>,
    opened: bool,
    peer: Option<Relay>,
}

#[derive(Clone)]
struct Relay {
    caller: Caller,
    credential: Arc<str>,
}

impl RemoteServers {
    // A reservation and an open are separate IPC steps. Only the reservation can select a
    // target. A late open can never register or replace a reservation.
    pub(crate) fn reserve(&self, window: &str, handle: String) -> Result<(), &'static str> {
        if handle.len() != 36 || !handle.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
            return Err("Invalid server connection handle.");
        }
        let (closed, _) = watch::channel(());
        self.0.lock().map_err(|_| CLOSED)?.insert(
            window.into(),
            Some(Slot {
                handle,
                closed,
                opened: false,
                peer: None,
            }),
        );
        Ok(())
    }

    fn begin(&self, window: &str, handle: &str) -> Result<watch::Receiver<()>, &'static str> {
        let mut windows = self.0.lock().map_err(|_| CLOSED)?;
        let slot = windows
            .get_mut(window)
            .and_then(Option::as_mut)
            .filter(|slot| slot.handle == handle && !slot.opened)
            .ok_or(CLOSED)?;
        slot.opened = true;
        Ok(slot.closed.subscribe())
    }

    fn ready(&self, window: &str, handle: &str, relay: Relay) -> Result<(), &'static str> {
        let mut windows = self.0.lock().map_err(|_| CLOSED)?;
        let slot = windows
            .get_mut(window)
            .and_then(Option::as_mut)
            .filter(|slot| slot.handle == handle && slot.opened)
            .ok_or(CLOSED)?;
        slot.peer = Some(relay);
        Ok(())
    }

    fn connection(
        &self,
        window: &str,
        handle: &str,
    ) -> Result<(Relay, watch::Receiver<()>), ErrorObject> {
        let windows = self.0.lock().map_err(|_| unavailable(CLOSED))?;
        let slot = windows
            .get(window)
            .and_then(Option::as_ref)
            .filter(|slot| slot.handle == handle)
            .ok_or_else(|| unavailable(CLOSED))?;
        let relay = slot.peer.clone().ok_or_else(|| unavailable(CLOSED))?;
        Ok((relay, slot.closed.subscribe()))
    }

    /// Whether this window is attached to a server.
    pub(crate) fn attached(&self, window: &str) -> bool {
        self.0.lock().is_ok_and(
            |windows| matches!(windows.get(window), Some(Some(slot)) if slot.peer.is_some()),
        )
    }

    /// A call the app itself makes on a window's server connection.
    pub(crate) async fn window_call(
        &self,
        window: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, ErrorObject> {
        let handle = self
            .0
            .lock()
            .map_err(|_| unavailable(CLOSED))?
            .get(window)
            .and_then(Option::as_ref)
            .map(|slot| slot.handle.clone())
            .ok_or_else(|| unavailable(CLOSED))?;
        let (relay, closed) = self.connection(window, &handle)?;
        relayed(relay, closed, method, params).await
    }

    fn close(&self, window: &str, handle: &str) {
        if let Ok(mut windows) = self.0.lock()
            && let Some(slot) = windows.get_mut(window)
            && slot.as_ref().is_some_and(|slot| slot.handle == handle)
        {
            // Keep the remote selection after a loss or cancellation. Only an explicit
            // return to the local endpoint releases the desktop-local command guard.
            *slot = None;
        }
    }

    fn select_local(&self, window: &str) -> Result<(), &'static str> {
        let mut windows = self.0.lock().map_err(|_| CLOSED)?;
        if windows.get(window).is_some_and(Option::is_some) {
            return Err("Close the server connection before selecting the local daemon.");
        }
        windows.remove(window);
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum CatalogAction {
    List,
    Add { profile: ServerProfile },
    Remove { name: String },
}

#[derive(Serialize)]
pub(crate) struct Catalog {
    ssh: bool,
    profiles: Vec<SavedServer>,
}

/// A saved profile and the name of the native secret its bearer is stored under, for the command
/// the user stores it with; never the bearer itself.
#[derive(Serialize)]
struct SavedServer {
    #[serde(flatten)]
    profile: ServerProfile,
    credential: Option<String>,
}

impl SavedServer {
    fn new(profile: ServerProfile) -> Result<Self, &'static str> {
        let credential = profile.credential_name()?.map(|name| name.to_string());
        Ok(Self {
            profile,
            credential,
        })
    }
}

#[tauri::command]
pub(crate) async fn remote_profiles(action: CatalogAction) -> Result<Catalog, &'static str> {
    tokio::task::spawn_blocking(move || {
        match action {
            CatalogAction::List => {}
            CatalogAction::Add { profile } => records::add(profile)?,
            CatalogAction::Remove { name } => records::remove(&name)?,
        }
        Ok(Catalog {
            ssh: cfg!(unix),
            profiles: records::list()?
                .into_iter()
                .map(SavedServer::new)
                .collect::<Result<_, _>>()?,
        })
    })
    .await
    .map_err(|_| "The server catalog is unavailable.")?
}

#[tauri::command]
pub(crate) async fn remote_test<R: Runtime>(
    app: AppHandle<R>,
    name: String,
) -> Result<Value, &'static str> {
    let connection = timed_open(name, app.package_info().version.to_string(), false).await?;
    let handshake = checked_value(connection.client.daemon(), &connection.credential)?;
    #[cfg(unix)]
    if let Some(tunnel) = connection.tunnel {
        tunnel.stop().await;
    }
    Ok(handshake)
}

async fn timed_open(
    name: String,
    version: String,
    hold_lease: bool,
) -> Result<Connection, &'static str> {
    tokio::time::timeout(CONNECT_TIMEOUT, connect::open(name, version, hold_lease))
        .await
        .map_err(|_| "The server took too long to answer.")?
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum RelayEvent {
    Notification { value: Value },
    Closed,
}

#[tauri::command]
pub(crate) async fn remote_open<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, RemoteServers>,
    name: Option<String>,
    handle: String,
    events: Channel<RelayEvent>,
) -> Result<Value, &'static str> {
    let Some(name) = name else {
        state.reserve(window.label(), handle)?;
        crate::terminal::window_closed(window.app_handle(), window.label());
        if window.label() == "main" {
            crate::daemon::release_lease(window.app_handle());
        }
        return Ok(Value::Null);
    };
    let mut closed = state.begin(window.label(), &handle)?;
    let opened = tokio::select! {
        biased;
        _ = closed.changed() => return Err(CLOSED),
        opened = timed_open(name, window.app_handle().package_info().version.to_string(), true) => opened,
    };
    let result = opened.and_then(|connection| {
        let handshake = checked_value(connection.client.daemon(), &connection.credential)?;
        let (caller, notifications) = connection.client.into_split();
        state.ready(
            window.label(),
            &handle,
            Relay {
                caller,
                credential: connection.credential.clone(),
            },
        )?;
        let state = state.inner().clone();
        let label = window.label().to_owned();
        let handle = handle.clone();
        tauri::async_runtime::spawn(async move {
            forward_notifications(notifications, closed, &connection.credential, &events).await;
            state.close(&label, &handle);
            #[cfg(unix)]
            if let Some(tunnel) = connection.tunnel {
                tunnel.stop().await;
            }
        });
        Ok(handshake)
    });
    if result.is_err() {
        state.close(window.label(), &handle);
    }
    result
}

async fn forward_notifications(
    mut notifications: Notifications,
    mut closed: watch::Receiver<()>,
    credential: &str,
    events: &Channel<RelayEvent>,
) {
    loop {
        let notification = tokio::select! {
            biased;
            _ = closed.changed() => return,
            notification = notifications.next() => notification,
        };
        let Some(notification) = notification else {
            let _ = events.send(RelayEvent::Closed);
            return;
        };
        if send_notification(events, notification, credential).is_err() {
            return;
        }
    }
}

fn send_notification(
    events: &Channel<RelayEvent>,
    notification: Notification,
    credential: &str,
) -> tauri::Result<()> {
    if let Ok(value) = checked_value(notification, credential) {
        events.send(RelayEvent::Notification { value })?;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn remote_call<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, RemoteServers>,
    handle: String,
    method: String,
    params: Value,
) -> Result<Value, ErrorObject> {
    let (relay, closed) = state.connection(window.label(), &handle)?;
    relayed(relay, closed, &method, params).await
}

async fn relayed(
    relay: Relay,
    mut closed: watch::Receiver<()>,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let replied = tokio::select! {
        biased;
        _ = closed.changed() => return Err(unavailable(CLOSED)),
        replied = tokio::time::timeout(CALL_TIMEOUT, relay.caller.call_value(method, params)) => replied,
    };
    match replied {
        Ok(reply) => relay_reply(reply, &relay.credential),
        Err(_) => Err(unavailable("The server did not answer in time.")),
    }
}

fn relay_reply(reply: Result<Value, ClientError>, credential: &str) -> Result<Value, ErrorObject> {
    match reply {
        Ok(value) => checked_value(value, credential).map_err(unavailable),
        Err(ClientError::Rpc(error)) => checked_value(&error, credential)
            .map_or_else(|message| Err(unavailable(message)), |_| Err(error)),
        Err(_) => Err(unavailable(CLOSED)),
    }
}

fn unavailable(message: &str) -> ErrorObject {
    ErrorObject::new(UNAVAILABLE, message)
}

#[tauri::command]
pub(crate) fn remote_close<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, RemoteServers>,
    handle: String,
) {
    state.close(window.label(), &handle);
}

pub(crate) fn window_closed<R: Runtime>(app: &AppHandle<R>, window: &str) {
    if let Some(state) = app.try_state::<RemoteServers>()
        && let Ok(mut windows) = state.0.lock()
    {
        windows.remove(window);
    }
}

pub(crate) fn select_local<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), &'static str> {
    if let Some(state) = window.try_state::<RemoteServers>() {
        state.select_local(window.label())?;
    }
    Ok(())
}

pub(crate) fn refuse_local<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), &'static str> {
    if let Some(state) = window.try_state::<RemoteServers>()
        && state
            .0
            .lock()
            .map_err(|_| CLOSED)?
            .contains_key(window.label())
    {
        return Err(
            "This window is attached to another imperium-core. Desktop-local calls are unavailable.",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_withholds_sentinel_from_actual_channel_bytes_and_rpc_diagnostics() {
        use serde_json::json;
        use tauri::ipc::InvokeResponseBody;

        let sentinel = "private-test-credential-63-10";
        let seen = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&seen);
        let channel = Channel::new(move |body| {
            let InvokeResponseBody::Json(body) = body else {
                panic!("notification did not carry JSON");
            };
            capture.lock().unwrap().push(body);
            Ok(())
        });

        send_notification(
            &channel,
            Notification::new("ready", json!({"id": "ok"})),
            sentinel,
        )
        .unwrap();
        send_notification(
            &channel,
            Notification::new("message", json!({"text": sentinel})),
            sentinel,
        )
        .unwrap();
        let payloads = seen.lock().unwrap();
        assert_eq!(payloads.len(), 1);
        assert!(payloads[0].contains("ready"));
        assert!(payloads.iter().all(|message| !message.contains(sentinel)));

        assert_eq!(
            relay_reply(Ok(json!({"status": "done"})), sentinel).unwrap(),
            json!({"status": "done"})
        );
        let error = ErrorObject {
            code: -32010,
            message: format!("A remote error echoed {sentinel}"),
            data: Some(json!({"detail": sentinel})),
        };
        for refusal in [
            relay_reply(Ok(json!({"server": sentinel})), sentinel).unwrap_err(),
            relay_reply(Err(ClientError::Rpc(error)), sentinel).unwrap_err(),
            relay_reply(Err(ClientError::Protocol(sentinel.into())), sentinel).unwrap_err(),
        ] {
            assert!(!serde_json::to_string(&refusal).unwrap().contains(sentinel));
            assert!(!format!("{refusal:?}").contains(sentinel));
        }
    }

    #[test]
    fn attempts_are_window_scoped_and_a_stale_close_cannot_take_a_current_connection() {
        let servers = RemoteServers::default();
        let first = "11111111-1111-1111-1111-111111111111";
        let second = "22222222-2222-2222-2222-222222222222";
        servers.reserve("main", first.into()).unwrap();
        servers.close("main", first);
        servers.reserve("main", second.into()).unwrap();

        assert!(servers.begin("main", first).is_err());
        assert!(servers.begin("panel-1", second).is_err());
        let replacement = servers.begin("main", second).unwrap();
        assert!(servers.begin("main", second).is_err());
        servers.close("main", first);
        assert!(replacement.has_changed().is_ok());
        assert!(servers.select_local("main").is_err());
        servers.close("main", second);
        assert!(replacement.has_changed().is_err());
        assert!(servers.0.lock().unwrap().contains_key("main"));
        servers.select_local("main").unwrap();
        assert!(!servers.0.lock().unwrap().contains_key("main"));
    }
}
