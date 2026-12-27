use std::ffi::c_void;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::Kind;

const STATUS: i32 = 100;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn item(window: HWND, id: i32) -> Option<HWND> {
    // SAFETY: a plain lookup of a child control.
    unsafe { GetDlgItem(Some(window), id) }.ok()
}

fn text(window: HWND, id: i32) -> String {
    let mut buf = [0u16; 1024];
    // SAFETY: the slice carries its own length.
    let n = item(window, id).map_or(0, |c| unsafe { GetWindowTextW(c, &mut buf) });
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn send(window: HWND, id: i32, msg: u32, wp: usize, lp: isize) -> isize {
    item(window, id).map_or(0, |c| {
        // SAFETY: standard control messages with the documented parameters.
        unsafe { SendMessageW(c, msg, Some(WPARAM(wp)), Some(LPARAM(lp))) }.0
    })
}

fn set_text(window: HWND, id: i32, value: &str) {
    let value = wide(value);
    if let Some(c) = item(window, id) {
        // SAFETY: the string is null-terminated and copied by the control.
        let _ = unsafe { SetWindowTextW(c, PCWSTR(value.as_ptr())) };
    }
}

fn checked(window: HWND, id: i32) -> &'static str {
    // BST_CHECKED is 1.
    if send(window, id, BM_GETCHECK, 0, 0) == 1 {
        "on"
    } else {
        "off"
    }
}

fn settings_line(window: HWND) -> String {
    let size = [(21, "Small"), (22, "Medium"), (23, "Large")]
        .iter()
        .find(|(id, _)| checked(window, *id) == "on")
        .map_or("none", |(_, n)| n);
    let language = usize::try_from(send(window, 30, LB_GETCURSEL, 0, 0))
        .ok()
        .and_then(|i| ["English", "French", "German"].get(i))
        .map_or("none", |l| l);
    format!(
        "notifications={} dark={} autosave={} size={size} language={language}",
        checked(window, 11),
        checked(window, 12),
        checked(window, 13)
    )
}

fn pressed(window: HWND, id: i32) {
    // SAFETY: the class name read below identifies which app this window is.
    let kind = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
    let status = match (kind, id) {
        (0, 20) => format!("Saved: {}", text(window, 10)),
        (0, 21) => {
            set_text(window, 10, "");
            "Cleared".into()
        }
        (1, 40) => format!("Applied: {}", settings_line(window)),
        (1, 41) => {
            for id in [11, 12, 13, 21, 22, 23] {
                send(window, id, BM_SETCHECK, 0, 0);
            }
            send(window, 30, LB_SETCURSEL, usize::MAX, 0);
            "Reset".into()
        }
        (2, 40) => format!(
            "Submitted: name={} email={} subscribe={}",
            text(window, 10),
            text(window, 11),
            checked(window, 13)
        ),
        (2, 41) => {
            for id in [10, 11, 12] {
                set_text(window, id, "");
            }
            send(window, 13, BM_SETCHECK, 0, 0);
            "Reset".into()
        }
        _ => return,
    };
    set_text(window, STATUS, &format!("Status: {status}"));
}

unsafe extern "system" fn proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Only button clicks (notification code 0) act.
        WM_COMMAND if (wp.0 >> 16) == 0 => {
            pressed(window, (wp.0 & 0xffff) as i32);
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: ends the message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(window, msg, wp, lp) },
    }
}

struct Control(&'static str, &'static str, u32, i32, [i32; 4]);

fn controls(kind: Kind) -> Vec<Control> {
    let edit = WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32;
    let lines = WS_BORDER.0 | WS_TABSTOP.0 | (ES_MULTILINE | ES_AUTOVSCROLL) as u32;
    let check = BS_AUTOCHECKBOX as u32;
    let radio = BS_AUTORADIOBUTTON as u32;
    let mut all = match kind {
        Kind::Editor => vec![
            Control("STATIC", "Document", 0, -1, [10, 10, 200, 20]),
            Control("EDIT", "", lines, 10, [10, 30, 360, 120]),
            Control("BUTTON", "Save", 0, 20, [10, 160, 100, 30]),
            Control("BUTTON", "Clear", 0, 21, [120, 160, 100, 30]),
            Control("BUTTON", "Word wrap", check, 30, [240, 160, 120, 30]),
        ],
        Kind::Settings => vec![
            Control("BUTTON", "Notifications", check, 11, [10, 10, 160, 24]),
            Control("BUTTON", "Dark mode", check, 12, [10, 36, 160, 24]),
            Control("BUTTON", "Autosave", check, 13, [10, 62, 160, 24]),
            Control(
                "BUTTON",
                "Small",
                radio | WS_GROUP.0,
                21,
                [190, 10, 120, 24],
            ),
            Control("BUTTON", "Medium", radio, 22, [190, 36, 120, 24]),
            Control("BUTTON", "Large", radio, 23, [190, 62, 120, 24]),
            Control("STATIC", "Language", WS_GROUP.0, -1, [10, 95, 120, 20]),
            Control(
                "LISTBOX",
                "",
                WS_BORDER.0 | LBS_NOTIFY as u32,
                30,
                [10, 115, 200, 60],
            ),
            Control("BUTTON", "Apply", 0, 40, [10, 185, 100, 30]),
            Control("BUTTON", "Reset", 0, 41, [120, 185, 100, 30]),
        ],
        Kind::Form => vec![
            Control("STATIC", "Name", 0, -1, [10, 12, 80, 20]),
            Control("EDIT", "", edit, 10, [100, 10, 260, 24]),
            Control("STATIC", "Email", 0, -1, [10, 44, 80, 20]),
            Control("EDIT", "", edit, 11, [100, 42, 260, 24]),
            Control("STATIC", "Password", 0, -1, [10, 76, 80, 20]),
            Control(
                "EDIT",
                "",
                edit | ES_PASSWORD as u32,
                12,
                [100, 74, 260, 24],
            ),
            Control("BUTTON", "Subscribe", check, 13, [100, 106, 160, 24]),
            Control("BUTTON", "Submit", 0, 40, [100, 140, 100, 30]),
            Control("BUTTON", "Reset", 0, 41, [210, 140, 100, 30]),
        ],
    };
    all.push(Control(
        "STATIC",
        "Status: idle",
        0,
        STATUS,
        [10, 225, 360, 40],
    ));
    all
}

/// Shows the app and runs until its window closes.
pub fn run(kind: Kind) {
    let (title, number) = match kind {
        Kind::Editor => ("Lictor Fixture Editor", 0),
        Kind::Settings => ("Lictor Fixture Settings", 1),
        Kind::Form => ("Lictor Fixture Form", 2),
    };
    let title = wide(title);
    // SAFETY: plain window creation; every string is null-terminated and outlives its call.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance = HINSTANCE(module.0);
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("LictorFixture"),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(6 as *mut c_void),
            ..Default::default()
        });
        let Ok(window) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("LictorFixture"),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            400,
            200,
            400,
            320,
            None,
            None,
            Some(instance),
            None,
        ) else {
            return;
        };
        SetWindowLongPtrW(window, GWLP_USERDATA, number);
        for Control(class, label, style, id, [x, y, cx, cy]) in controls(kind) {
            let (class, label) = (wide(class), wide(label));
            let _ = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR(label.as_ptr()),
                WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
                x,
                y,
                cx,
                cy,
                Some(window),
                Some(HMENU(id as isize as *mut c_void)),
                Some(instance),
                None,
            );
        }
        for language in ["English", "French", "German"] {
            let value = wide(language);
            send(window, 30, LB_ADDSTRING, 0, value.as_ptr() as isize);
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
