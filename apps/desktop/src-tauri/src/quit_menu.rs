//! Quit on macOS. The default menu's Quit (Cmd+Q) terminates the process without a close request
//! for any window, so the page never gets to ask about unsaved files (src/editor/CloseGuard.tsx).
//! It is replaced by an item that closes the main window, which asks and then quits. Elsewhere
//! quitting already goes through the window's close request.

#[cfg(not(target_os = "macos"))]
pub(crate) fn install<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder
}

#[cfg(target_os = "macos")]
pub(crate) fn install<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::Manager;

    const QUIT: &str = "imperium-quit";
    builder
        .menu(|app| {
            let menu = Menu::default(app)?;
            // The default menu's first submenu is the app's own, and Quit is its last item.
            if let Some(own) = menu.items()?.first().and_then(|item| item.as_submenu()) {
                let count = own.items()?.len();
                if count > 0 {
                    own.remove_at(count - 1)?;
                }
                let label = format!("Quit {}", app.package_info().name);
                own.append(&MenuItem::with_id(app, QUIT, label, true, Some("Cmd+Q"))?)?;
            }
            Ok(menu)
        })
        .on_menu_event(|app, event| {
            if event.id.0 != QUIT {
                return;
            }
            match app.get_webview_window("main") {
                Some(main) => {
                    // The question must be in sight to be answered.
                    let _ = main.unminimize();
                    let _ = main.show();
                    let _ = main.set_focus();
                    if main.close().is_err() {
                        app.exit(0);
                    }
                }
                None => app.exit(0),
            }
        })
}
