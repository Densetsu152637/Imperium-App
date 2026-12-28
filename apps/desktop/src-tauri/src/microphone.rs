//! The microphone for push-to-talk. On Linux wry never turns WebKitGTK media streams on and sets
//! no permission handler, so `getUserMedia` is unavailable there; this turns them on and allows the
//! microphone, and only the microphone, in the app's own windows. A plugin hook rather than the
//! window builder, because detached panel windows are made by the interface. Windows and macOS ask
//! the user themselves.

use tauri::{Runtime, plugin::TauriPlugin};

/// Whether the window is one of the app's own (the main window or a detached panel); never a mod
/// or a browser window.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn own_window(label: &str) -> bool {
    label == "main" || label.starts_with("panel-")
}

/// The plugin that enables capture as each webview comes up.
pub(crate) fn plugin<R: Runtime>() -> TauriPlugin<R> {
    let builder = tauri::plugin::Builder::<R, ()>::new("microphone");
    #[cfg(target_os = "linux")]
    let builder = builder.on_webview_ready(|webview| {
        if !own_window(webview.label()) {
            return;
        }
        let allowed = webview.with_webview(|platform| {
            use webkit2gtk::glib::prelude::Cast;
            use webkit2gtk::{
                PermissionRequestExt, SettingsExt, UserMediaPermissionRequest,
                UserMediaPermissionRequestExt, WebViewExt,
            };
            let view = platform.inner();
            if let Some(settings) = WebViewExt::settings(&view) {
                settings.set_enable_media_stream(true);
            }
            view.connect_permission_request(|_, request| {
                let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
                    return false;
                };
                if media.is_for_audio_device() && !media.is_for_video_device() {
                    request.allow();
                } else {
                    request.deny();
                }
                true
            });
        });
        if let Err(error) = allowed {
            tracing::warn!(%error, "the microphone could not be enabled for a window");
        }
    });
    builder.build()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_apps_own_windows_get_the_microphone() {
        for label in ["main", "panel-files", "panel-session_1"] {
            assert!(super::own_window(label), "{label}");
        }
        for label in ["mod-frame", "browser", "browser-takeover", "mainx", ""] {
            assert!(!super::own_window(label), "{label}");
        }
    }
}
