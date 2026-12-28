//! The Imperium phone app's native side: a Tauri 2 mobile project whose web view shows the React
//! page. This Rust core owns the connections to the paired computers and the device tokens; the
//! page reaches it only through the commands listed in `build.rs`, and its CSP allows no network
//! origin. The commands here only pass their arguments on:
//!
//! - `bridge`: the command layer, one link per paired computer, tested without Tauri;
//! - `pairing`: what the user entered to pair, and the pinned TLS behind the bridge;
//! - `computers`: the list of paired computers;
//! - `lock`: the app lock in front of calls that act on a computer;
//! - `credential`: the device tokens, in the Android Keystore and the iOS Keychain;
//! - `links`: links open in the system browser, never in the web view.

mod alerts;
#[cfg(target_os = "android")]
mod background;
mod bridge;
#[cfg(any(test, target_os = "android"))]
mod check;
mod computers;
mod credential;
#[cfg(feature = "e2e")]
mod e2e;
mod links;
mod lock;
mod notify;
mod pairing;
mod relay;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use imperium_phone_link::Credential;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::plugin::{PluginApi, TauriPlugin};
use tauri::{AppHandle, Manager, State, Wry};

use alerts::{Alerts, Schedule};
use bridge::{Bridge, BridgeError, BridgeEvent, ComputerView};
use computers::ComputerStore;
use lock::{AppLock, Authenticator};
use notify::{Notifier, NotifySettings};
use pairing::PairingEntry;
use relay::{Account, RelayDialer};

/// The line the smoke jobs wait for in logcat (Android) and in the simulator's unified log (iOS,
/// where Tauri redirects stderr to os_log).
pub const READY_LINE: &str = "IMPERIUM_PHONE_READY";

/// Written once the page has rendered and called `app_ready`.
fn announce(line: &str) {
    #[cfg(target_os = "android")]
    log::info!("{line}");
    #[cfg(not(target_os = "android"))]
    eprintln!("{line}");
}

/// The page calls this after its first render.
#[tauri::command]
fn app_ready() {
    announce(READY_LINE);
}

/// The Unix time, which a pairing link's expiry is checked against.
fn now() -> u64 {
    // A clock before 1970 reads as the end of time, so every link has expired.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |since| since.as_secs())
}

// The commands are async so that they run off the main thread: the Android credential store
// answers on that thread, and a command waiting on it there would wait for itself.

/// The paired computers and where their links stand.
#[tauri::command]
async fn computers(bridge: State<'_, Bridge>) -> Result<Vec<ComputerView>, BridgeError> {
    Ok(bridge.computers())
}

/// Pairs with a computer from a pairing link, as the phone named `device`.
#[tauri::command]
async fn pair(
    app: AppHandle,
    bridge: State<'_, Bridge>,
    alerts: State<'_, Alerts>,
    entry: PairingEntry,
    device: String,
) -> Result<ComputerView, BridgeError> {
    let first = bridge.computers().is_empty();
    let computer = bridge.pair(entry, &device, now()).await?;
    if first {
        alerts::ask_permission(&app);
    }
    alerts.sync(bridge.computers().len());
    Ok(computer)
}

/// Forgets a computer and deletes its token.
#[tauri::command]
async fn unpair(
    bridge: State<'_, Bridge>,
    alerts: State<'_, Alerts>,
    computer: String,
) -> Result<(), BridgeError> {
    bridge.unpair(&computer)?;
    alerts.sync(bridge.computers().len());
    Ok(())
}

/// The notification switches, and whether this platform has the background check.
#[derive(serde::Serialize)]
struct NotifyView {
    #[serde(flatten)]
    settings: NotifySettings,
    background_supported: bool,
}

#[tauri::command]
async fn notify_settings(alerts: State<'_, Alerts>) -> Result<NotifyView, BridgeError> {
    Ok(NotifyView {
        settings: alerts.notifier.settings(),
        background_supported: cfg!(target_os = "android"),
    })
}

#[tauri::command]
async fn set_notify_settings(
    bridge: State<'_, Bridge>,
    alerts: State<'_, Alerts>,
    notifications: bool,
    background: bool,
) -> Result<(), BridgeError> {
    alerts
        .notifier
        .set_settings(NotifySettings {
            notifications,
            background,
        })
        .map_err(|message| BridgeError::new(bridge::ErrorKind::Invalid, message))?;
    alerts.sync(bridge.computers().len());
    Ok(())
}

/// Tries a computer again now.
#[tauri::command]
async fn reconnect(bridge: State<'_, Bridge>, computer: String) -> Result<(), BridgeError> {
    bridge.reconnect(&computer)
}

/// Whether this phone holds an Imperium account key.
#[tauri::command]
async fn signed_in(account: State<'_, Account>) -> Result<bool, BridgeError> {
    Ok(account.signed_in())
}

/// Signs in to Imperium Cloud in the system browser, for reaching computers away from home.
#[tauri::command]
async fn sign_in(app: AppHandle, account: State<'_, Account>) -> Result<(), BridgeError> {
    account.sign_in(|url| links::open(&app, url)).await?;
    Ok(())
}

/// Removes the account key and every computer's relay key and ticket.
#[tauri::command]
async fn sign_out(
    bridge: State<'_, Bridge>,
    account: State<'_, Account>,
) -> Result<(), BridgeError> {
    let computers: Vec<String> = bridge.computers().into_iter().map(|view| view.id).collect();
    let removed = account.sign_out(&computers);
    // A running link holds the keys and the ticket in memory: it is replaced, not woken.
    bridge.restart_all();
    removed
}

/// Calls a method on a computer.
#[tauri::command]
async fn rpc_call(
    bridge: State<'_, Bridge>,
    computer: String,
    method: String,
    params: Value,
) -> Result<Value, BridgeError> {
    bridge.call(&computer, method, params).await
}

/// Sends every computer's notifications and link changes to `events`, replacing any earlier
/// subscription, and starts the links.
#[tauri::command]
async fn rpc_subscribe(
    app: AppHandle,
    bridge: State<'_, Bridge>,
    events: Channel<BridgeEvent>,
) -> Result<(), BridgeError> {
    bridge.subscribe(Box::new(move |event| {
        if let Some(alerts) = app.try_state::<Alerts>() {
            alerts.observe(&event);
        }
        // A page that is gone needs no events; its successor subscribes again.
        let _ = events.send(event);
    }));
    Ok(())
}

/// Opens a web address in the system browser.
#[tauri::command]
async fn open_link(app: AppHandle, url: String) -> Result<(), BridgeError> {
    links::open(&app, &url)
}

#[cfg(target_os = "android")]
fn credentials(api: PluginApi<Wry, ()>) -> Result<Arc<dyn Credential>, Box<dyn std::error::Error>> {
    Ok(Arc::new(credential::android::KeystoreCredential::register(
        api,
    )?))
}

#[cfg(target_os = "ios")]
fn credentials(
    _api: PluginApi<Wry, ()>,
) -> Result<Arc<dyn Credential>, Box<dyn std::error::Error>> {
    Ok(Arc::new(credential::ios::KeychainCredential))
}

/// The desktop build only serves checks and tests: its tokens are gone when it closes.
#[cfg(desktop)]
fn credentials(
    _api: PluginApi<Wry, ()>,
) -> Result<Arc<dyn Credential>, Box<dyn std::error::Error>> {
    Ok(Arc::new(imperium_phone_link::MemoryCredential::new()))
}

#[cfg(target_os = "android")]
fn schedule(api: &PluginApi<Wry, ()>) -> Result<Schedule, Box<dyn std::error::Error>> {
    let job =
        api.register_android_plugin("io.github.densetsu152637.imperium.phone", "BackgroundCheck")?;
    Ok(Arc::new(move |enabled| {
        // Scheduling again at the next start repairs a failure here. The error names Android's
        // exception or the missing command, never anything of the user's.
        if let Err(error) =
            job.run_mobile_plugin::<()>("set", serde_json::json!({ "enabled": enabled }))
        {
            log::warn!("the background check could not be changed: {error}");
        }
    }))
}

/// Only Android checks in the background.
#[cfg(not(target_os = "android"))]
fn schedule(_api: &PluginApi<Wry, ()>) -> Result<Schedule, Box<dyn std::error::Error>> {
    Ok(Arc::new(|_| {}))
}

/// Whether calls that act on a computer wait for the app lock.
#[tauri::command]
async fn get_lock(bridge: State<'_, Bridge>) -> Result<bool, BridgeError> {
    Ok(bridge.lock().enabled())
}

/// Turns the app lock on or off; turning it off asks the user to authenticate.
#[tauri::command]
async fn set_lock(bridge: State<'_, Bridge>, enabled: bool) -> Result<(), BridgeError> {
    bridge.lock().set(enabled).await
}

#[cfg(all(mobile, not(feature = "e2e")))]
fn authenticator(app: &AppHandle) -> Arc<dyn Authenticator> {
    Arc::new(lock::Device(app.clone()))
}

#[cfg(all(desktop, not(feature = "e2e")))]
fn authenticator(_app: &AppHandle) -> Arc<dyn Authenticator> {
    Arc::new(lock::Device)
}

#[cfg(feature = "e2e")]
fn authenticator(_app: &AppHandle) -> Arc<dyn Authenticator> {
    Arc::new(lock::AlwaysYes)
}

/// Registers the background job's switch, in a plugin of its own: Android keeps one class per
/// plugin name, so under the shell's name the token store would replace it.
fn background() -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("phone-background")
        .setup(|app, api| {
            app.manage(schedule(&api)?);
            Ok(())
        })
        .build()
}

/// Makes the bridge, before any window exists that could call it, and keeps the web view on the
/// app's own page.
fn shell() -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("phone-shell")
        .on_navigation(|_, url| links::may_load(url))
        .setup(|app, api| {
            let dir = app.path().app_data_dir()?;
            let computers = ComputerStore::open(&dir)?;
            let paired = computers.all().len();
            let schedule = app.state::<Schedule>().inner().clone();
            let credentials = credentials(api)?;
            let account = Account::new(Arc::clone(&credentials));
            app.manage(account.clone());
            app.manage(Bridge::new(
                Arc::new(RelayDialer::new(account)),
                credentials,
                computers,
                Arc::new(AppLock::open(&dir, authenticator(app))),
            ));
            let alerts = Alerts::start(app.clone(), Notifier::new(&dir), schedule);
            alerts.sync(paired);
            app.manage(alerts);
            Ok(())
        })
        .build()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("ImperiumPhone"),
    );

    let builder = tauri::Builder::default()
        .plugin(background())
        .plugin(shell());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_notification::init());
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    // Asked from Rust only: the page has no permission for it.
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_biometric::init());
    #[cfg(mobile)]
    let builder = builder.plugin(
        tauri_plugin_opener::Builder::new()
            .open_js_links_on_click(false)
            .build(),
    );
    #[cfg(feature = "e2e")]
    let builder = builder.setup(|app| {
        e2e::start(app.handle().clone());
        Ok(())
    });
    builder
        .invoke_handler(tauri::generate_handler![
            #[cfg(feature = "e2e")]
            e2e::e2e_pet_shown,
            app_ready,
            computers,
            get_lock,
            notify_settings,
            open_link,
            pair,
            reconnect,
            rpc_call,
            rpc_subscribe,
            set_lock,
            set_notify_settings,
            sign_in,
            sign_out,
            signed_in,
            unpair
        ])
        .run(tauri::generate_context!())
        .expect("the Imperium phone app failed to start");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_line_is_the_one_the_smoke_scripts_wait_for() {
        let android = include_str!("../../test/ci/android-smoke.sh");
        let ios = include_str!("../../test/ci/ios-smoke.sh");
        assert!(android.contains(READY_LINE));
        assert!(ios.contains(READY_LINE));
    }
}
