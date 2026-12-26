//! Native window glass: the operating system's own translucent material behind the interface
//! (Acrylic on Windows 11 from build 22523, Mica on the builds before it; vibrancy on macOS), so the desktop shows, blurred, through
//! the window. The interface asks for it once it has painted (`window_glass`), and paints its own
//! tint over it, so the window is never bare glass: it opens solid, in the palette's background
//! (`paint_background`), and becomes glass when the page is ready. Anywhere the effect is not to
//! be had (Linux, an older Windows, a detached panel's window, a failure) the window stays solid,
//! and the command says so, which is what the interface goes by.

use tauri::window::{Color, Effect, EffectState, EffectsBuilder};

/// The first Windows 11 build, which has Mica.
const WINDOWS_11_BUILD: u32 = 22_000;
/// The first build with the system backdrop attribute, through which Acrylic is drawn without
/// the lag in resizing and dragging that the older composition call has (window-vibrancy 0.6.0
/// picks between the two at this build).
const SYSTEM_BACKDROP_BUILD: u32 = 22_523;

/// The native material a window is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Material {
    Acrylic,
    Mica,
    Vibrancy,
}

/// The material for a Windows build (the kernel version's text, such as `"22631"`): Acrylic where
/// it is drawn through the system backdrop, Mica on the Windows 11 builds before that, none on
/// anything older or unreadable.
fn windows_material(build: Option<&str>) -> Option<Material> {
    let number = build.and_then(|text| text.trim().parse::<u32>().ok())?;
    if number >= SYSTEM_BACKDROP_BUILD {
        Some(Material::Acrylic)
    } else if number >= WINDOWS_11_BUILD {
        Some(Material::Mica)
    } else {
        None
    }
}

/// The material this machine can draw the window in, if any.
fn material() -> Option<Material> {
    if cfg!(target_os = "macos") {
        Some(Material::Vibrancy)
    } else if cfg!(target_os = "windows") {
        windows_material(sysinfo::System::kernel_version().ok().as_deref())
    } else {
        None
    }
}

/// Turns the window's native effect on or off; returns whether it is on afterwards. Off, and
/// after any failure, the window is solid again in the saved palette's background.
pub fn apply(window: &tauri::WebviewWindow, enabled: bool) -> bool {
    if let Some(material) = material().filter(|_| enabled) {
        let effect = match material {
            Material::Acrylic => Effect::Acrylic,
            Material::Mica => Effect::Mica,
            Material::Vibrancy => Effect::UnderWindowBackground,
        };
        let effects = EffectsBuilder::new()
            .effect(effect)
            .state(EffectState::Active)
            .build();
        // Nothing is painted under the page: the window layer stops filling its background, and
        // the webview's own becomes clear, so the material shows wherever the page is not opaque.
        let webview: &tauri::Webview = window.as_ref();
        let on = window.set_effects(effects).is_ok()
            && webview.window().set_background_color(None).is_ok()
            && webview
                .set_background_color(Some(Color(0, 0, 0, 0)))
                .is_ok();
        if on {
            return true;
        }
    }
    let _ = window.set_effects(None);
    crate::paint_background(window);
    false
}

/// From the interface: draw this window as glass (`enabled`) or solid. Only the main window may
/// be glass; a detached panel's window is always solid. Returns whether the effect is on.
#[tauri::command]
pub fn window_glass(window: tauri::WebviewWindow, enabled: bool) -> bool {
    window.label() == "main" && apply(&window, enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_gets_acrylic_only_where_it_does_not_lag_and_mica_before_that() {
        for (build, want) in [
            (Some("26300"), Some(Material::Acrylic)),
            (Some("22631"), Some(Material::Acrylic)),
            (Some("22523"), Some(Material::Acrylic)),
            (Some("22522"), Some(Material::Mica)),
            (Some(" 22000\n"), Some(Material::Mica)),
            (Some("21999"), None),
            (Some("19045"), None),
            (Some("6.1.7601"), None),
            (Some(""), None),
            (None, None),
        ] {
            assert_eq!(windows_material(build), want, "{build:?}");
        }
    }
}
