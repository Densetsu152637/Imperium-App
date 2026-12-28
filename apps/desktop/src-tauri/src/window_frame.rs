//! The window frame: the system's own (the default), or Imperium's, chosen in Settings →
//! Appearance. It is decided before the main window is built, since changing it on a live window
//! leaves artefacts. Detached panel windows always keep the system frame.
//!
//! On Windows the system decorations go (the shadow stays, and with it the resize edges) and the
//! title bar draws minimise, maximise or restore and close (`WindowControls.tsx`). On macOS the
//! system's traffic lights stay, over an overlay title bar. Linux keeps the system frame.

use tauri::{Manager, Runtime, WebviewWindowBuilder};

/// The frame a window is built with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    System,
    Windows,
    Mac,
}

/// What a custom frame asks of the window builder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub decorations: bool,
    pub shadow: bool,
    /// macOS: the page lies under the title bar, whose title is hidden.
    pub overlay_title_bar: bool,
}

impl Frame {
    /// The frame for the window `label`, where `imperium` says that Imperium's frame was chosen
    /// and `os` is as `std::env::consts::OS` names it. Only the main window takes it.
    pub fn choose(label: &str, imperium: bool, os: &str) -> Self {
        match os {
            "windows" if imperium && label == "main" => Self::Windows,
            "macos" if imperium && label == "main" => Self::Mac,
            _ => Self::System,
        }
    }

    /// `None` for the system frame: the builder is then left as configured.
    pub fn options(self) -> Option<Options> {
        match self {
            Self::System => None,
            Self::Windows => Some(Options {
                decorations: false,
                shadow: true,
                overlay_title_bar: false,
            }),
            Self::Mac => Some(Options {
                decorations: true,
                shadow: true,
                overlay_title_bar: true,
            }),
        }
    }

    /// The script that tells the page which frame its window was built with: the saved choice
    /// may since have changed, and applies only at the next start. None for the system frame.
    pub fn script(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::Windows => Some("window.__IMPERIUM_WINDOW_FRAME__=\"windows\";"),
            Self::Mac => Some("window.__IMPERIUM_WINDOW_FRAME__=\"mac\";"),
        }
    }

    pub fn apply<'a, R: Runtime, M: Manager<R>>(
        self,
        builder: WebviewWindowBuilder<'a, R, M>,
    ) -> WebviewWindowBuilder<'a, R, M> {
        let Some(options) = self.options() else {
            return builder;
        };
        let builder = builder
            .decorations(options.decorations)
            .shadow(options.shadow);
        if options.overlay_title_bar {
            overlay_title_bar(builder)
        } else {
            builder
        }
    }
}

#[cfg(target_os = "macos")]
fn overlay_title_bar<'a, R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
}

/// Only macOS has an overlay title bar, and only there is one chosen.
#[cfg(not(target_os = "macos"))]
fn overlay_title_bar<'a, R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    builder
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRANTS: [&str; 3] = [
        "core:window:allow-minimize",
        "core:window:allow-start-dragging",
        "core:window:allow-toggle-maximize",
    ];

    #[test]
    fn each_system_gets_its_own_options_and_only_the_main_window_any() {
        assert_eq!(Frame::choose("main", true, "windows"), Frame::Windows);
        assert_eq!(Frame::choose("main", true, "macos"), Frame::Mac);
        assert_eq!(Frame::choose("main", true, "linux"), Frame::System);
        for os in ["windows", "macos", "linux"] {
            assert_eq!(Frame::choose("main", false, os), Frame::System, "{os}");
            assert_eq!(
                Frame::choose("panel-files", true, os),
                Frame::System,
                "{os}"
            );
        }

        assert_eq!(Frame::System.options(), None);
        assert_eq!(Frame::System.script(), None);
        assert_eq!(
            Frame::Windows.options(),
            Some(Options {
                decorations: false,
                shadow: true,
                overlay_title_bar: false
            })
        );
        // macOS keeps the system's decorations, and with them the traffic lights.
        assert_eq!(
            Frame::Mac.options(),
            Some(Options {
                decorations: true,
                shadow: true,
                overlay_title_bar: true
            })
        );
        assert!(Frame::Windows.script().unwrap().contains("\"windows\""));
        assert!(Frame::Mac.script().unwrap().contains("\"mac\""));
    }

    #[test]
    fn the_frames_permissions_are_in_a_capability_of_the_main_window_alone() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut found = false;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let capability: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let strings = |key: &str| -> Vec<String> {
                let mut list: Vec<String> = capability[key]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect();
                list.sort();
                list
            };
            let windows = strings("windows");
            // A wildcard could name a panel too.
            if windows
                .iter()
                .any(|window| window.starts_with("panel") || window.contains('*'))
            {
                for permission in strings("permissions") {
                    assert!(
                        !GRANTS.contains(&permission.as_str()),
                        "{}: {permission}",
                        path.display()
                    );
                }
            }
            if path
                .file_name()
                .is_some_and(|name| name == "main-window.json")
            {
                found = true;
                assert_eq!(windows, ["main"]);
                assert_eq!(strings("permissions"), GRANTS);
                assert!(capability.get("remote").is_none());
                assert!(capability.get("webviews").is_none());
            }
        }
        assert!(found, "capabilities/main-window.json");
    }

    /// The access control as the app loads it, asked over IPC.
    #[test]
    fn only_the_main_windows_own_page_may_drag_minimise_and_maximise() {
        use tauri::test::{INVOKE_KEY, mock_builder};
        use tauri::webview::InvokeRequest;

        fn request(command: &str, origin: &str, label: &str) -> InvokeRequest {
            let mut headers = tauri::http::HeaderMap::new();
            headers.insert("origin", origin.parse().unwrap());
            InvokeRequest {
                cmd: format!("plugin:window|{command}"),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: origin.parse().unwrap(),
                body: tauri::ipc::InvokeBody::Json(serde_json::json!({"label": label})),
                headers,
                invoke_key: INVOKE_KEY.to_string(),
            }
        }

        let app = mock_builder()
            .build(crate::context())
            .expect("the app builds with the real capability files");
        let window = |label: &str| {
            tauri::WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .unwrap()
        };
        let main = window("main");
        let own = main.url().unwrap().origin().ascii_serialization();
        let panel = window("panel-files");
        let frame = window("mod-frame");
        for command in ["start_dragging", "minimize", "toggle_maximize"] {
            let answer = tauri::test::get_ipc_response(&main, request(command, &own, "main"));
            assert!(answer.is_ok(), "{command}: {:?}", answer.err());
            for (webview, origin, label) in [
                (&panel, own.as_str(), "panel-files"),
                (&frame, own.as_str(), "mod-frame"),
                (&main, "imperium-mod://frame/index.html", "main"),
                (&main, "https://example.com", "main"),
            ] {
                let error = tauri::test::get_ipc_response(webview, request(command, origin, label))
                    .expect_err(command)
                    .to_string();
                assert!(
                    error.contains("not allowed"),
                    "{command} {label} {origin}: {error}"
                );
            }
        }
    }
}
