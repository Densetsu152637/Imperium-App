//! The Windows backend: UI Automation for one window, Lictor's own consent and confirmation
//! windows, and its always-on-top Stop window with the Ctrl+Alt+F12 shortcut.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS,
    GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, VK_F12,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, PCWSTR, w};

use crate::engine::{Action, Ask, Condition, Element, Fault, Gate, MAX_ELEMENTS, Role, Surface};

/// Control ids of the Stop window, public so tests can press it.
pub const STOP_BUTTON: usize = 1;
pub const STOP_HOTKEY: i32 = 1;

const MAX_DEPTH: usize = 12;
const MAX_VISITED: usize = 2000;

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn pid_of(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

/// Whether the process runs elevated. Anything that cannot be read counts as elevated.
fn elevated(pid: u32) -> bool {
    // SAFETY: the handles are closed below and the buffer matches the requested class.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true;
        };
        let mut token = HANDLE::default();
        let mut result = true;
        if OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok() {
            let mut info = TOKEN_ELEVATION::default();
            let mut len = 0;
            let size = size_of::<TOKEN_ELEVATION>() as u32;
            let ptr = (&raw mut info).cast();
            if GetTokenInformation(token, TokenElevation, Some(ptr), size, &mut len).is_ok() {
                result = info.TokenIsElevated != 0;
            }
            let _ = CloseHandle(token);
        }
        let _ = CloseHandle(process);
        result
    }
}

/// The input desktop is not the user's ("Default"): locked, secure desktop or unreadable.
fn desktop_locked() -> bool {
    // SAFETY: the desktop handle is closed below and the name buffer length is passed in bytes.
    unsafe {
        let access = DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS.0);
        let Ok(desk) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, access) else {
            return true;
        };
        let mut name = [0u16; 64];
        let mut needed = 0;
        let read = GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            Some(&mut needed),
        );
        let _ = CloseDesktop(desk);
        let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        read.is_err() || String::from_utf16_lossy(&name[..end]) != "Default"
    }
}

fn title(window: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: the slice carries its own length.
    let n = unsafe { GetWindowTextW(window, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// The one visible window whose title contains `part`; none or several is refused.
pub fn find_window(part: &str) -> Option<isize> {
    unsafe extern "system" fn each(window: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the vector below, alive for the whole enumeration.
        let found = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
        // SAFETY: a plain query on the enumerated window.
        if unsafe { IsWindowVisible(window) }.as_bool() {
            found.push(window.0 as isize);
        }
        true.into()
    }
    let mut all: Vec<isize> = Vec::new();
    // SAFETY: the callback only uses the vector while EnumWindows runs.
    unsafe { EnumWindows(Some(each), LPARAM((&raw mut all) as isize)) }.ok()?;
    all.retain(|w| !part.is_empty() && title(hwnd(*w)).contains(part));
    match all[..] {
        [one] => Some(one),
        _ => None,
    }
}

unsafe extern "system" fn stop_proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: the user data is null or the `Arc<Gate>` the window thread keeps alive.
    let gate = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Gate).as_ref() };
    let pressed = match msg {
        WM_HOTKEY => true,
        WM_COMMAND => wp.0 & 0xffff == STOP_BUTTON,
        WM_CLOSE => true,
        _ => false,
    };
    if pressed && let Some(gate) = gate {
        gate.stop();
    }
    match msg {
        WM_DESTROY => {
            if let Some(gate) = gate {
                gate.stop();
            }
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: the default handling for everything else (WM_CLOSE destroys the window).
        _ => unsafe { DefWindowProcW(window, msg, wp, lp) },
    }
}

fn stop_window(gate: *const Gate) -> Option<HWND> {
    // SAFETY: plain window creation; all strings are static and null-terminated.
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None).ok()?.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(stop_proc),
            hInstance: instance,
            lpszClassName: w!("LictorStop"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("LictorStop"),
            w!("Lictor is controlling a window"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            40,
            40,
            320,
            130,
            None,
            None,
            Some(instance),
            None,
        )
        .ok()?;
        SetWindowLongPtrW(window, GWLP_USERDATA, gate as isize);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            w!("STOP (Ctrl+Alt+F12)"),
            WS_CHILD | WS_VISIBLE,
            20,
            20,
            260,
            50,
            Some(window),
            Some(HMENU(STOP_BUTTON as *mut c_void)),
            Some(instance),
            None,
        )
        .ok()?;
        let keys = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        if RegisterHotKey(Some(window), STOP_HOTKEY, keys, u32::from(VK_F12.0)).is_err() {
            let _ = DestroyWindow(window);
            return None;
        }
        Some(window)
    }
}

/// The Stop window and shortcut, on their own thread so a stalled call cannot delay them.
pub struct ControlSurface {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

impl ControlSurface {
    /// Fails when the window or the shortcut cannot be set up: no grant without both stop paths.
    pub fn start(gate: Arc<Gate>) -> Option<ControlSurface> {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let window = stop_window(Arc::as_ptr(&gate));
            let _ = tx.send(window.map(|w| w.0 as isize));
            if window.is_some() {
                let mut msg = MSG::default();
                // SAFETY: the standard message loop of the thread that owns the window.
                unsafe {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            gate.stop();
        });
        let window = rx.recv().ok().flatten()?;
        Some(ControlSurface {
            window,
            thread: Some(thread),
        })
    }

    pub fn window(&self) -> isize {
        self.window
    }
}

fn alive(window: HWND) -> bool {
    // SAFETY: plain queries that accept a stale handle.
    unsafe {
        IsWindow(Some(window)).as_bool()
            && IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
    }
}

impl Drop for ControlSurface {
    fn drop(&mut self) {
        // SAFETY: posting to a stale window only fails.
        let _ = unsafe { PostMessageW(Some(hwnd(self.window)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Lictor's own consent and confirmation windows; "No" is the default.
pub struct Windowed {
    pub target_title: String,
}

fn yes(text: &str) -> bool {
    let text = wide(text);
    let style = MB_YESNO | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND | MB_ICONWARNING;
    // SAFETY: both strings are null-terminated and outlive the call.
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Lictor"), style) == IDYES }
}

impl Ask for Windowed {
    fn consent(&mut self) -> bool {
        yes(&format!(
            "Let Lictor read and control this window?\n\n{}\n\nStop at any time with the Stop window or Ctrl+Alt+F12.",
            self.target_title
        ))
    }

    fn confirm(&mut self, action_class: &str, role: &str, name: &str, text: Option<&str>) -> bool {
        let value = text.map_or_else(String::new, |text| format!("\n\nText to write:\n{text}"));
        yes(&format!(
            "Allow this action in {}?\n\n{action_class} on {role}: {name}{value}",
            self.target_title
        ))
    }
}

/// One selected window through UI Automation.
pub struct Uia {
    automation: IUIAutomation,
    target: isize,
    pid: u32,
    control: isize,
}

impl Uia {
    /// Refuses elevated windows, windows of this process and windows that do not exist.
    pub fn attach(target: isize, control: &ControlSurface) -> Option<Uia> {
        let pid = pid_of(hwnd(target));
        // SAFETY: a plain query.
        if pid == 0 || pid == unsafe { GetCurrentProcessId() } || elevated(pid) {
            return None;
        }
        // SAFETY: COM setup on the calling thread; a repeated initialisation is harmless.
        let automation = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?
        };
        Some(Uia {
            automation,
            target,
            pid,
            control: control.window,
        })
    }

    pub fn title(&self) -> String {
        title(hwnd(self.target))
    }

    fn element(&self, node: &IUIAutomationElement) -> Result<Element, Fault> {
        // SAFETY: property reads on a live COM element; a dead one returns an error.
        unsafe {
            let f = |_| Fault;
            // Anything that cannot be shown to be unprotected counts as protected.
            let protected = node.CurrentIsPassword().map_or(true, |b| b.as_bool());
            let role = role(node.CurrentControlType().map_err(f)?);
            let mut element = Element {
                role,
                name: String::new(),
                value: None,
                on: None,
                enabled: node.CurrentIsEnabled().map_err(f)?.as_bool(),
                protected,
            };
            if protected {
                return Ok(element);
            }
            element.name = node.CurrentName().map_err(f)?.to_string();
            if let Ok(p) = node.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            {
                element.value = Some(p.CurrentValue().map_err(f)?.to_string());
            }
            if let Ok(p) =
                node.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            {
                element.on = Some(p.CurrentToggleState().map_err(f)? == ToggleState_On);
            } else if let Ok(p) = node.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                UIA_SelectionItemPatternId,
            ) {
                element.on = Some(p.CurrentIsSelected().map_err(f)?.as_bool());
            }
            Ok(element)
        }
    }
}

fn role(id: UIA_CONTROLTYPE_ID) -> Role {
    const ROLES: [(UIA_CONTROLTYPE_ID, Role); 11] = [
        (UIA_ButtonControlTypeId, Role::Button),
        (UIA_CheckBoxControlTypeId, Role::CheckBox),
        (UIA_ComboBoxControlTypeId, Role::ComboBox),
        (UIA_DocumentControlTypeId, Role::Document),
        (UIA_EditControlTypeId, Role::Edit),
        (UIA_ListControlTypeId, Role::List),
        (UIA_ListItemControlTypeId, Role::ListItem),
        (UIA_MenuItemControlTypeId, Role::MenuItem),
        (UIA_RadioButtonControlTypeId, Role::RadioButton),
        (UIA_TabItemControlTypeId, Role::TabItem),
        (UIA_TextControlTypeId, Role::Text),
    ];
    ROLES
        .iter()
        .find(|(t, _)| *t == id)
        .map_or(Role::Other, |(_, r)| *r)
}

impl Surface for Uia {
    type Node = IUIAutomationElement;

    fn condition(&mut self) -> Condition {
        let target = hwnd(self.target);
        // SAFETY: plain queries.
        let (exists, front) = unsafe { (IsWindow(Some(target)).as_bool(), GetForegroundWindow()) };
        // SAFETY: as above.
        let own = unsafe { GetCurrentProcessId() };
        Condition {
            target_ok: exists && pid_of(target) == self.pid && !elevated(self.pid),
            focused: front == target || pid_of(front) == own,
            control_alive: alive(hwnd(self.control)),
            locked: desktop_locked(),
        }
    }

    fn snapshot(&mut self) -> Result<Vec<(Self::Node, Element)>, Fault> {
        let mut found = Vec::new();
        // SAFETY: tree walking over the selected window's own element.
        unsafe {
            let walker = self.automation.ControlViewWalker().map_err(|_| Fault)?;
            let root = self
                .automation
                .ElementFromHandle(hwnd(self.target))
                .map_err(|_| Fault)?;
            let mut queue = std::collections::VecDeque::from([(root, 0usize)]);
            let mut visited = 0;
            while let Some((parent, depth)) = queue.pop_front() {
                let mut next = walker.GetFirstChildElement(&parent).ok();
                while let Some(node) = next {
                    visited += 1;
                    if visited > MAX_VISITED || found.len() >= MAX_ELEMENTS {
                        return Ok(found);
                    }
                    next = walker.GetNextSiblingElement(&node).ok();
                    // Only the selected process's elements are in scope.
                    if node.CurrentProcessId().ok() != i32::try_from(self.pid).ok() {
                        continue;
                    }
                    let Ok(element) = self.element(&node) else {
                        continue;
                    };
                    if element.protected {
                        continue;
                    }
                    if depth < MAX_DEPTH {
                        queue.push_back((node.clone(), depth + 1));
                    }
                    found.push((node, element));
                }
            }
        }
        Ok(found)
    }

    fn read(&mut self, node: &Self::Node) -> Result<Element, Fault> {
        self.element(node)
    }

    fn perform(&mut self, node: &Self::Node, action: &Action) -> Result<(), Fault> {
        let f = |_| Fault;
        // SAFETY: pattern calls on the element checked just before.
        unsafe {
            match action {
                Action::Invoke => node
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke())
                    .map_err(f),
                Action::Toggle => node
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle())
                    .map_err(f),
                Action::Select => node
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                        UIA_SelectionItemPatternId,
                    )
                    .and_then(|p| p.Select())
                    .map_err(f),
                Action::SetValue(text) => node
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(text.as_str())))
                    .map_err(f),
            }
        }
    }

    fn refocus(&mut self) {
        // SAFETY: a request the system may refuse; the focus check then refuses the action.
        let _ = unsafe { SetForegroundWindow(hwnd(self.target)) };
    }
}
