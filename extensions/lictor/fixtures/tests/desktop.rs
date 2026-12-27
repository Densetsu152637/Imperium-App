//! Against the real fixtures through UI Automation. These need an interactive, unlocked desktop,
//! so they are ignored by default (run: `cargo test -p lictor-fixtures -- --ignored
//! --test-threads=1`). Do not touch the machine while they run: focus changes refuse actions.

#![cfg(windows)]

use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lictor::win::{ControlSurface, STOP_BUTTON, STOP_HOTKEY, Uia, find_window};
use lictor::{Ask, Engine, Gate, Outcome, Refusal};
use lictor_profile::tasks;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_COMMAND, WM_HOTKEY};

struct App(Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Yes;

impl Ask for Yes {
    fn consent(&mut self) -> bool {
        true
    }
    fn confirm(&mut self, _: &str, _: &str, _: &str, _: Option<&str>) -> bool {
        true
    }
}

fn start(exe: &str, title: &str) -> (App, isize) {
    let app = App(Command::new(exe).spawn().unwrap());
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(window) = find_window(title) {
            return (app, window);
        }
        assert!(Instant::now() < end, "the fixture did not show a window");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "needs an interactive desktop"]
fn password_fields_never_appear() {
    let (_app, window) = start(
        env!("CARGO_BIN_EXE_lictor-fixture-form"),
        "Lictor Fixture Form",
    );
    let gate = Arc::new(Gate::default());
    let control = ControlSurface::start(Arc::clone(&gate)).unwrap();
    let mut engine = Engine::new(Uia::attach(window, &control).unwrap(), gate);
    engine.grant(&mut Yes, Duration::from_secs(60)).unwrap();
    let seen = engine.observe().unwrap();
    assert!(
        seen.elements
            .iter()
            .any(|(_, e)| e.role.name() == "edit" && e.name == "Email")
    );
    assert!(
        !seen
            .elements
            .iter()
            .any(|(_, e)| e.role.name() == "edit" && e.name == "Password")
    );
}

#[test]
#[ignore = "needs an interactive desktop"]
fn button_and_shortcut_stop_within_250_ms_p95() {
    let mut times = Vec::new();
    for round in 0..40 {
        let gate = Arc::new(Gate::default());
        let control = ControlSurface::start(Arc::clone(&gate)).unwrap();
        let window = HWND(control.window() as *mut std::ffi::c_void);
        let (msg, wp) = if round % 2 == 0 {
            (WM_HOTKEY, STOP_HOTKEY as usize)
        } else {
            (WM_COMMAND, STOP_BUTTON)
        };
        let start = Instant::now();
        // SAFETY: posting to the Stop window of this test.
        unsafe { PostMessageW(Some(window), msg, WPARAM(wp), LPARAM(0)) }.unwrap();
        while gate.live() != Err(Refusal::Stopped) {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::hint::spin_loop();
        }
        times.push(start.elapsed());
    }
    times.sort();
    assert!(times[times.len() * 95 / 100] <= Duration::from_millis(250));
}

#[test]
#[ignore = "needs an interactive desktop"]
fn recorded_tasks_reach_their_postconditions() {
    let mut passed = 0;
    for task in tasks::all() {
        let (exe, title) = match task.fixture.as_str() {
            "editor" => (
                env!("CARGO_BIN_EXE_lictor-fixture-editor"),
                "Lictor Fixture Editor",
            ),
            "settings" => (
                env!("CARGO_BIN_EXE_lictor-fixture-settings"),
                "Lictor Fixture Settings",
            ),
            _ => (
                env!("CARGO_BIN_EXE_lictor-fixture-form"),
                "Lictor Fixture Form",
            ),
        };
        let (_app, window) = start(exe, title);
        let gate = Arc::new(Gate::default());
        let control = ControlSurface::start(Arc::clone(&gate)).unwrap();
        let mut engine = Engine::new(Uia::attach(window, &control).unwrap(), gate);
        engine.grant(&mut Yes, Duration::from_secs(60)).unwrap();
        let done = task.steps.iter().all(|step| {
            let seen = engine.observe().unwrap();
            tasks::replay(step, &seen).is_some_and(|p| engine.act(&p, &mut Yes) == Outcome::Done)
        });
        std::thread::sleep(Duration::from_millis(100));
        if done && tasks::met(&task, &engine.observe().unwrap()) {
            passed += 1;
        } else {
            eprintln!("missed: {}", task.id);
        }
    }
    assert!(passed >= 27, "{passed} of 30");
}
