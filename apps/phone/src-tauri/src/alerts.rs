//! The foreground app's notifications: what the computers send over the open links, and a look
//! every 30 seconds for waiting approvals and finished sessions. It also asks for the permission
//! after the first pairing and keeps the Android background check scheduled or cancelled.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tauri::{AppHandle, Manager, Wry};
use tokio::sync::mpsc;

use crate::bridge::{Bridge, BridgeEvent, LinkStatus};
use crate::notify::{Note, Notifier};

const LOOK_EVERY: Duration = Duration::from_secs(30);

/// Schedules (`true`) or cancels the platform's background check.
pub type Schedule = Arc<dyn Fn(bool) + Send + Sync>;

pub struct Alerts {
    pub notifier: Notifier,
    pub schedule: Schedule,
    events: mpsc::UnboundedSender<(String, String, Value)>,
}

impl Alerts {
    /// Keeps the state and starts the two tasks. Called while the shell plugin is set up.
    pub fn start(app: AppHandle<Wry>, notifier: Notifier, schedule: Schedule) -> Self {
        let (events, mut received) = mpsc::unbounded_channel::<(String, String, Value)>();
        let (handle, each) = (app.clone(), notifier.clone());
        tauri::async_runtime::spawn(async move {
            while let Some((computer, method, params)) = received.recv().await {
                let Some(name) = name_of(&handle, &computer) else {
                    continue;
                };
                post(&handle, each.event(&computer, &name, &method, &params));
            }
        });
        let each = notifier.clone();
        tauri::async_runtime::spawn(async move {
            let mut working = HashMap::new();
            loop {
                tokio::time::sleep(LOOK_EVERY).await;
                look(&app, &each, &mut working).await;
            }
        });
        Alerts {
            notifier,
            schedule,
            events,
        }
    }

    /// Takes a bridge event. It is called with the bridge's lock held, so it only queues.
    pub fn observe(&self, event: &BridgeEvent) {
        if let BridgeEvent::Notification {
            computer,
            method,
            params,
        } = event
        {
            // The receiver lives as long as the app.
            let _ = self
                .events
                .send((computer.clone(), method.clone(), params.clone()));
        }
    }

    /// Schedules or cancels the background check to match the switches and the paired computers.
    pub fn sync(&self, paired: usize) {
        let (schedule, notifier) = (self.schedule.clone(), self.notifier.clone());
        // Off this thread: the Android plugin answers on the main thread, which setup runs on.
        tauri::async_runtime::spawn_blocking(move || {
            schedule(notifier.wants_background(paired));
        });
    }
}

fn name_of(app: &AppHandle<Wry>, computer: &str) -> Option<String> {
    app.try_state::<Bridge>()?
        .computers()
        .into_iter()
        .find(|view| view.id == computer)
        .map(|view| view.name)
}

/// One look at every connected computer, which catches what was queued before the link was up.
pub async fn look(
    app: &AppHandle<Wry>,
    notifier: &Notifier,
    working: &mut HashMap<String, HashMap<String, bool>>,
) {
    let Some(bridge) = app.try_state::<Bridge>() else {
        return;
    };
    for view in bridge.computers() {
        if view.status != LinkStatus::Connected {
            continue;
        }
        if let Ok(listed) = bridge
            .call(&view.id, "approvals.list".into(), json!({}))
            .await
            && let Some(approvals) = listed["approvals"].as_array()
        {
            post(app, notifier.approvals(&view.id, &view.name, approvals));
        }
        if let Ok(listed) = bridge
            .call(&view.id, "session.list".into(), json!({}))
            .await
            && let Some(sessions) = listed["sessions"].as_array()
        {
            let seen = working.entry(view.id.clone()).or_default();
            post(app, notifier.finished(&view.name, sessions, seen));
        }
    }
}

#[cfg(mobile)]
fn post(app: &AppHandle<Wry>, notes: Vec<Note>) {
    use tauri_plugin_notification::NotificationExt;
    for note in notes {
        // A refused permission is the user's answer: nothing more to do.
        let _ = app
            .notification()
            .builder()
            .id(note.id)
            .title(note.title)
            .body(note.body)
            .show();
    }
}

#[cfg(desktop)]
fn post(_app: &AppHandle<Wry>, _notes: Vec<Note>) {}

/// Asks for the notification permission, off the async runtime: the answer is the user's.
pub fn ask_permission(app: &AppHandle<Wry>) {
    #[cfg(mobile)]
    {
        use tauri_plugin_notification::NotificationExt;
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let _ = app.notification().request_permission();
        });
    }
    #[cfg(desktop)]
    let _ = app;
}
