//! Native shell: opens the window, connects the interface to `imperium-core` (starting the bundled
//! daemon when none is running), and keeps the app up to date.
//!
//! Started with `--background-update` (the login entry for "Check for updates when the computer
//! starts"), it opens no window: it checks for an update, installs one if found, and exits.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auto_merge;
mod browser;
mod browser_takeover;
mod daemon;
mod declassify;
mod file_write;
mod harness_approval;
mod microphone;
mod mod_frames;
mod mod_latch;
mod phone_pair;
mod plugin_approval;
mod pool_indicator;
mod quit_menu;
mod remote_servers;
mod reveal;
mod runtime_call;
mod session_erase;
mod store;
mod terminal;
mod update;
mod upload;
mod webview2_policy;
mod window_frame;
mod window_glass;

use tauri::Manager;

/// The colour ids of apps/desktop/src/settings/colours.ts, in its order; each names a palette of
/// both themes (test/boot.test.ts holds the two files together).
const DARK_PALETTES: [&str; 15] = [
    "white", "silver", "cyan", "teal", "green", "lime", "amber", "orange", "rose", "magenta",
    "violet", "indigo", "blue", "sky", "red",
];
const LIGHT_PALETTES: [&str; 15] = [
    "white", "silver", "cyan", "teal", "green", "lime", "amber", "orange", "rose", "magenta",
    "violet", "indigo", "blue", "sky", "red",
];

/// A saved palette as one of the names this version knows, else `None` (the theme's default).
/// The settings file is free text, so nothing from it goes further than this match.
fn known_palette(names: &[&'static str], saved: Option<&str>) -> Option<&'static str> {
    names.iter().copied().find(|name| saved == Some(*name))
}

/// What the settings say the first paint should wear, for `seed_script`.
#[derive(Default)]
struct FirstPaint {
    theme: Option<&'static str>,
    dark: Option<&'static str>,
    light: Option<&'static str>,
    window: Option<f64>,
    glass: Option<f64>,
}

/// The script run in the webview before the page's own: it hands the saved theme, palettes and
/// transparency sliders to boot.js (public/boot.js, which reads these local-storage keys), so a
/// webview with nothing remembered (a first launch after an upgrade, cleared data, a copied
/// config folder) still paints the first frame as saved. The theme and palettes are written
/// every time; a slider only where nothing is remembered, because the page remembers the value
/// in effect, which the operating system's reduced-transparency setting may have made 0.
/// Only known names and plain numbers are written into the script.
fn seed_script(saved: &FirstPaint) -> String {
    let always = [
        ("imperium.theme", saved.theme),
        ("imperium.palette.dark", saved.dark),
        ("imperium.palette.light", saved.light),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some(format!("s.setItem(\"{key}\",\"{}\");", value?)));
    let if_absent = [
        ("imperium.glass", saved.glass),
        ("imperium.window", saved.window),
    ]
    .into_iter()
    .filter_map(|(key, value)| {
        let fraction = value.filter(|number| number.is_finite())?.clamp(0.0, 1.0);
        Some(format!(
            "if(s.getItem(\"{key}\")===null)s.setItem(\"{key}\",\"{fraction:.3}\");"
        ))
    });
    let writes: String = always.chain(if_absent).collect();
    format!("try{{if(window.top===window){{var s=localStorage;{writes}}}}}catch(e){{}}")
}

/// `--bg` of a theme's palette (packages/ui styles/tokens.css; test/boot.test.ts holds this to
/// apps/desktop/src/settings/palettes.ts). A palette this version does not know, or none, is the
/// theme's default.
fn background(light: bool, palette: Option<&str>) -> tauri::window::Color {
    use tauri::window::Color;
    match (light, palette) {
        (true, Some("white")) => Color(0xef, 0xef, 0xef, 0xff),
        (true, Some("silver")) => Color(0xf0, 0xef, 0xed, 0xff),
        (true, Some("cyan")) => Color(0xe9, 0xf5, 0xf9, 0xff),
        (true, Some("teal")) => Color(0xe7, 0xf6, 0xf7, 0xff),
        (true, Some("green")) => Color(0xe9, 0xf6, 0xf0, 0xff),
        (true, Some("lime")) => Color(0xee, 0xf5, 0xeb, 0xff),
        (true, Some("amber")) => Color(0xf3, 0xef, 0xe3, 0xff),
        (true, Some("orange")) => Color(0xf8, 0xed, 0xe4, 0xff),
        (true, Some("rose")) => Color(0xfb, 0xeb, 0xeb, 0xff),
        (true, Some("magenta")) => Color(0xf6, 0xec, 0xf2, 0xff),
        (true, Some("violet")) => Color(0xf1, 0xed, 0xfa, 0xff),
        (true, Some("indigo")) => Color(0xed, 0xee, 0xfc, 0xff),
        (true, Some("sky")) => Color(0xeb, 0xf4, 0xfb, 0xff),
        (true, Some("red")) => Color(0xfa, 0xed, 0xed, 0xff),
        (true, _) => Color(0xe7, 0xf0, 0xfc, 0xff),
        (false, Some("white")) => Color(0x08, 0x08, 0x08, 0xff),
        (false, Some("silver")) => Color(0x09, 0x08, 0x06, 0xff),
        (false, Some("cyan")) => Color(0x03, 0x0c, 0x0f, 0xff),
        (false, Some("teal")) => Color(0x03, 0x0c, 0x0d, 0xff),
        (false, Some("green")) => Color(0x06, 0x0c, 0x07, 0xff),
        (false, Some("lime")) => Color(0x08, 0x0b, 0x04, 0xff),
        (false, Some("amber")) => Color(0x0b, 0x09, 0x06, 0xff),
        (false, Some("orange")) => Color(0x0e, 0x08, 0x06, 0xff),
        (false, Some("rose")) => Color(0x0e, 0x08, 0x08, 0xff),
        (false, Some("magenta")) => Color(0x11, 0x03, 0x0d, 0xff),
        (false, Some("violet")) => Color(0x0a, 0x05, 0x14, 0xff),
        (false, Some("indigo")) => Color(0x07, 0x06, 0x16, 0xff),
        (false, Some("sky")) => Color(0x04, 0x0b, 0x11, 0xff),
        (false, Some("red")) => Color(0x10, 0x07, 0x08, 0xff),
        (false, _) => Color(0x04, 0x08, 0x13, 0xff),
    }
}

/// Makes the window solid: colours its native background to the saved theme (the system's under
/// "system") and that theme's saved palette, matching `--bg` in packages/ui styles/tokens.css, and
/// gives the webview the same opaque colour. Every window opens this way, while it is still
/// hidden, so the first frame shown is never white and never bare glass; the main window becomes
/// native glass afterwards, when the interface asks (`window_glass`), and comes back here
/// whenever the effect is turned off. The configuration gives the window no colour of its own:
/// the shell repaints a transparent window's surface with that build-time colour on every
/// redraw, where no later change reaches it, and it would tint the glass.
pub(crate) fn paint_background(window: &tauri::WebviewWindow) {
    let light = match store::saved_theme() {
        Some("light") => true,
        Some("dark") => false,
        _ => window
            .theme()
            .is_ok_and(|theme| theme == tauri::Theme::Light),
    };
    let palette = store::saved_palette(if light { "lightPalette" } else { "darkPalette" });
    let _ = window.set_background_color(Some(background(light, palette.as_deref())));
}

/// What the saved settings say the first paint should wear. Palettes are mapped to the names
/// this version knows before they go anywhere.
fn saved_first_paint() -> FirstPaint {
    FirstPaint {
        theme: store::saved_theme(),
        dark: known_palette(
            &DARK_PALETTES,
            store::saved_palette("darkPalette").as_deref(),
        ),
        light: known_palette(
            &LIGHT_PALETTES,
            store::saved_palette("lightPalette").as_deref(),
        ),
        window: store::saved_fraction("windowTransparency"),
        glass: store::saved_fraction("glassTransparency"),
    }
}

/// Opens the configured windows. They are made here rather than from the configuration, so the
/// login run never shows one.
fn open_windows(app: &tauri::App) -> tauri::Result<()> {
    for window in &app.config().app.windows {
        // Built hidden and shown once its native background matches the theme, so
        // the system's white never shows before the interface paints.
        let builder =
            tauri::WebviewWindowBuilder::from_config(app.handle(), window)?.visible(false);
        // The frame is decided before the window exists (see `window_frame`).
        let frame = window_frame::Frame::choose(
            &window.label,
            store::saved_imperium_frame(),
            std::env::consts::OS,
        );
        let mut builder = frame.apply(builder);
        if let Some(script) = frame.script() {
            builder = builder.initialization_script(script);
        }
        // With nothing remembered in the webview (first launch after an upgrade,
        // cleared data) the saved look is handed to boot.js before the first paint.
        builder = builder.initialization_script(seed_script(&saved_first_paint()));
        let built = builder.build()?;
        paint_background(&built);
        built.show()?;
        // Once, after the first show: the OS then gives the window keyboard focus, so
        // shortcuts (Ctrl+,) work without a click first. Best effort.
        let _ = built.set_focus();
    }
    Ok(())
}

/// A window's events: closing detaches it from its terminals, and closing the main window quits.
fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    // A window that closes detaches from its terminals.
    if matches!(event, tauri::WindowEvent::Destroyed) {
        terminal::window_closed(window.app_handle(), window.label());
        remote_servers::window_closed(window.app_handle(), window.label());
        upload::window_closed(window.app_handle(), window.label());
    }
    // The paths of a drop are recorded here, from the window's own event (see `upload`).
    if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
        upload::dropped(window.app_handle(), window.label(), paths);
    }
    // Closing the main window quits the app, taking any detached panel windows with it
    // (they are not docked, so they reopen at the next start). Exiting here runs the
    // `RunEvent::Exit` handling below. It waits for the window to be destroyed: on a close
    // request the page first asks about unsaved files.
    if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
        window.app_handle().exit(0);
    }
}

/// The app's configuration, capabilities and assets. The one place `generate_context!` is
/// expanded: each expansion embeds the Info.plist on macOS, so a second one (a test's) would
/// define its symbol twice and fail to link.
pub(crate) fn context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

fn main() {
    // First, before anything loads a DLL by name: search only the app directory and System32.
    // A failure is logged, not fatal: the app still runs, only without the narrower search.
    #[cfg(windows)]
    if let Err(error) = imperium_ipc::harden_dll_search() {
        eprintln!("could not narrow the DLL search path: {error}");
    }
    let background = update::background();
    // What refuses both native relays, shared (see `mod_latch`).
    let latch = mod_latch::ModLatch::new();
    quit_menu::install(tauri::Builder::default())
        .plugin(microphone::plugin())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name(update::LOGIN_ENTRY)
                .arg(update::BACKGROUND_FLAG)
                .build(),
        )
        .manage(daemon::DaemonControl::default())
        .manage(remote_servers::RemoteServers::default())
        // The files chosen or dropped for upload to a server.
        .manage(upload::Uploads::default())
        // The app's own environment, read at start (see `plugin_approval`).
        .manage(plugin_approval::Guard::capture())
        // The connection the Browser panel's takeover goes through (see `browser_takeover`).
        .manage(browser_takeover::Takeover::default())
        // The relay that carries terminal traffic for the windows (see `terminal`).
        .manage(terminal::Relay::new(latch.clone()))
        // The relay that saves files, refused together with terminals (see `file_write`).
        .manage(file_write::FileRelay::new(latch))
        // The trusted mods' modules the daemon vouched for in this run (see `mod_frames`).
        .manage(mod_frames::TrustedMods::default())
        .register_uri_scheme_protocol(mod_frames::SCHEME, |context, request| {
            mod_frames::serve(context.app_handle(), request)
        })
        .manage(pool_indicator::Indicator::default())
        .setup(move |app| {
            if !background {
                open_windows(app)?;
            }
            update::setup(app.handle());
            pool_indicator::follow(app.handle().clone());
            Ok(())
        })
        .on_window_event(on_window_event)
        .invoke_handler(tauri::generate_handler![
            browser::open_external,
            pool_indicator::pool_indicator,
            daemon::daemon_endpoint,
            remote_servers::remote_profiles,
            remote_servers::remote_test,
            remote_servers::remote_open,
            remote_servers::remote_call,
            remote_servers::remote_close,
            upload::upload_choose,
            upload::upload_dropped,
            upload::upload_send,
            upload::upload_cancel,
            daemon::daemon_status,
            daemon::daemon_start,
            daemon::daemon_stop,
            daemon::daemon_restart,
            daemon::daemon_log,
            daemon::daemon_set_keep_running,
            store::store_read,
            store::store_write,
            store::store_folder,
            store::save_export,
            update::update_status,
            update::update_check,
            update::update_set_channel,
            update::update_set_schedule,
            update::update_restart,
            update::update_install_now,
            update::update_switch_install,
            plugin_approval::plugin_approve,
            harness_approval::harness_approve,
            auto_merge::auto_merge_enable,
            phone_pair::phone_pair_link,
            declassify::declassify_conversation,
            runtime_call::runtime_user_call,
            session_erase::session_erase,
            browser_takeover::browser_control,
            browser_takeover::browser_act,
            browser_takeover::browser_pane,
            browser_takeover::browser_cookies_opt_out,
            browser_takeover::browser_clear_data,
            browser_takeover::browser_cookie_sources,
            browser_takeover::browser_cookie_import,
            terminal::terminal_open,
            terminal::terminal_attach,
            terminal::terminal_detach,
            terminal::terminal_input,
            terminal::terminal_resize,
            terminal::terminal_close,
            terminal::terminal_list,
            file_write::files_write,
            file_write::projects_trust,
            file_write::lang_resume,
            file_write::lang_request,
            file_write::lang_keep_paused,
            file_write::projects_untrust,
            mod_frames::mod_load_trusted,
            reveal::reveal_file,
            window_glass::window_glass,
        ])
        .build(context())
        .expect("the Imperium window could not start")
        .run(move |app, event| {
            if let tauri::RunEvent::Exit = event {
                // The daemon is not stopped here: the app's lease on it ends with the process,
                // and a daemon the app started exits once nothing else uses it. The login run
                // never started the daemon, so leaves it alone.
                if !background {
                    update::install_on_exit(app);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// *Full screen* in the slide show (`set_fullscreen`) is granted to the app's own pages in the
    /// main and detached panel windows, and to nothing else.
    #[test]
    fn full_screen_is_granted_to_the_apps_own_pages_only() {
        use tauri::test::{INVOKE_KEY, mock_builder};
        use tauri::webview::InvokeRequest;

        fn request(origin: &str, label: &str) -> InvokeRequest {
            let mut headers = tauri::http::HeaderMap::new();
            headers.insert("origin", origin.parse().unwrap());
            InvokeRequest {
                cmd: "plugin:window|set_fullscreen".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: origin.parse().unwrap(),
                body: tauri::ipc::InvokeBody::Json(
                    serde_json::json!({"label": label, "value": true}),
                ),
                headers,
                invoke_key: INVOKE_KEY.to_string(),
            }
        }

        let app = mock_builder()
            .build(context())
            .expect("the app builds with the real capability files");
        let window = |label: &str| {
            tauri::WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .unwrap()
        };
        let main = window("main");
        let own = main.url().unwrap().origin().ascii_serialization();
        for (label, webview) in [
            ("main", main.clone()),
            ("panel-files", window("panel-files")),
        ] {
            let answer = tauri::test::get_ipc_response(&webview, request(&own, label));
            assert!(answer.is_ok(), "{label}: {:?}", answer.err());
        }
        for origin in [
            "about:blank",
            "data:text/html,frame",
            "imperium-mod://frame/index.html",
            "http://imperium-mod.localhost/index.html",
            "https://example.com",
        ] {
            let error = tauri::test::get_ipc_response(&main, request(origin, "main"))
                .expect_err(origin)
                .to_string();
            assert!(error.contains("not allowed"), "{origin}: {error}");
        }
        let error = tauri::test::get_ipc_response(&window("mod-frame"), request(&own, "mod-frame"))
            .expect_err("frame")
            .to_string();
        assert!(error.contains("not allowed"), "{error}");
    }

    #[test]
    fn a_saved_palette_is_a_known_name_or_nothing() {
        assert_eq!(
            known_palette(&DARK_PALETTES, Some("orange")),
            Some("orange")
        );
        assert_eq!(known_palette(&LIGHT_PALETTES, Some("sky")), Some("sky"));
        // A name from before the colour table, a later version's, markup, or none: the default.
        for odd in [
            Some("peach"),
            Some("sunset"),
            Some("\");alert(1);//"),
            Some(""),
            None,
        ] {
            assert_eq!(known_palette(&DARK_PALETTES, odd), None, "{odd:?}");
        }
    }

    #[test]
    fn the_seed_script_writes_the_saved_look_for_boot_js() {
        let script = seed_script(&FirstPaint {
            theme: Some("light"),
            dark: Some("orange"),
            light: Some("sky"),
            window: Some(0.5),
            glass: Some(2.0),
        });
        assert_eq!(
            script,
            concat!(
                "try{if(window.top===window){var s=localStorage;",
                "s.setItem(\"imperium.theme\",\"light\");",
                "s.setItem(\"imperium.palette.dark\",\"orange\");",
                "s.setItem(\"imperium.palette.light\",\"sky\");",
                "if(s.getItem(\"imperium.glass\")===null)s.setItem(\"imperium.glass\",\"1.000\");",
                "if(s.getItem(\"imperium.window\")===null)s.setItem(\"imperium.window\",\"0.500\");",
                "}}catch(e){}"
            )
        );
    }

    #[test]
    fn the_seed_script_leaves_out_what_was_never_saved() {
        // An older settings document: only the theme.
        let script = seed_script(&FirstPaint {
            theme: Some("dark"),
            ..FirstPaint::default()
        });
        assert_eq!(
            script,
            "try{if(window.top===window){var s=localStorage;s.setItem(\"imperium.theme\",\"dark\");}}catch(e){}"
        );
        // No settings at all, and a number that is not one.
        let empty = seed_script(&FirstPaint {
            glass: Some(f64::NAN),
            ..FirstPaint::default()
        });
        assert_eq!(
            empty,
            "try{if(window.top===window){var s=localStorage;}}catch(e){}"
        );
    }
}
