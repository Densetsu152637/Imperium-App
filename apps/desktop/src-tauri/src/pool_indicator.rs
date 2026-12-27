//! The tray icon that shows while this computer's daemon has worker mode on, and the same answer
//! for the window's header. It follows the daemon on the local socket, whatever server the window
//! shows, and no setting removes it.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Runtime};

use crate::plugin_approval::connect;

const EVERY: Duration = Duration::from_secs(5);
const TRAY: &str = "pool-worker";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Shown {
    enabled: bool,
    paused: bool,
}

#[derive(Default)]
pub struct Indicator(Mutex<Option<Shown>>);

/// Worker mode as `pool.worker.status` answered it, when it is on.
fn shown(answer: &Value) -> Option<Shown> {
    let enabled = answer.get("enabled")?.as_bool()?;
    enabled.then(|| Shown {
        enabled,
        paused: answer
            .get("paused")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn words(mode: Shown) -> &'static str {
    if mode.paused {
        "Imperium: worker mode paused"
    } else {
        "Imperium: worker mode on"
    }
}

/// One read of the daemon. No daemon, or one without the pool, means nothing is on.
async fn read(version: String) -> Option<Shown> {
    let mut client = connect(version).await.ok()?;
    let call = client.call_value("pool.worker.status", serde_json::json!({}));
    let answer = tokio::time::timeout(EVERY, call).await.ok()?.ok()?;
    shown(&answer)
}

/// Builds the tray on first need, then shows or hides it.
fn show<R: Runtime>(app: &AppHandle<R>, mode: Option<Shown>) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id(TRAY) {
        tray.set_visible(mode.is_some())?;
        if let Some(mode) = mode {
            tray.set_tooltip(Some(words(mode)))?;
        }
        return Ok(());
    }
    let Some(mode) = mode else {
        return Ok(());
    };
    let line = MenuItem::new(app, words(mode), false, None::<&str>)?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip(words(mode))
        .menu(&Menu::with_items(app, &[&line])?);
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Follows the local daemon for as long as the app runs.
pub(crate) fn follow<R: Runtime>(app: AppHandle<R>) {
    tauri::async_runtime::spawn(async move {
        loop {
            let mode = read(app.package_info().version.to_string()).await;
            let changed = app
                .state::<Indicator>()
                .0
                .lock()
                .map(|mut last| std::mem::replace(&mut *last, mode) != mode)
                .unwrap_or(false);
            if changed {
                let handle = app.clone();
                // The tray belongs to the main thread. A Linux desktop without the indicator
                // library panics inside it: the header still shows worker mode.
                let _ = app.run_on_main_thread(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        show(&handle, mode)
                    }));
                    if !matches!(result, Ok(Ok(()))) {
                        tracing::warn!("the worker mode tray icon could not be shown");
                    }
                });
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

#[tauri::command]
pub fn pool_indicator(indicator: tauri::State<'_, Indicator>) -> Option<Shown> {
    indicator.0.lock().ok().and_then(|mode| *mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_indicator_follows_only_an_enabled_worker() {
        assert_eq!(shown(&serde_json::json!({"enabled": false})), None);
        assert_eq!(shown(&serde_json::json!({})), None);
        let on = shown(&serde_json::json!({"enabled": true, "paused": true})).expect("on");
        assert!(on.paused);
        assert_eq!(words(on), "Imperium: worker mode paused");
    }
}
