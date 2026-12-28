//! `lictor <part of a window title>`: asks for consent, then reads commands from standard input:
//! `observe`, or one proposal as JSON. The log (time, action class, outcome) goes to standard error.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::io::BufRead;
    use std::sync::Arc;
    use std::time::Duration;

    use lictor::win::{ControlSurface, Uia, Windowed, find_window};
    use lictor::{Engine, Gate, Proposal};

    let fail = |why: &str| {
        eprintln!("lictor: {why}");
        std::process::ExitCode::FAILURE
    };
    let Some(part) = std::env::args().nth(1) else {
        return fail("usage: lictor <part of a window title>");
    };
    let Some(target) = find_window(&part) else {
        return fail("exactly one visible window must match");
    };
    let gate = Arc::new(Gate::default());
    let Some(control) = ControlSurface::start(Arc::clone(&gate)) else {
        return fail("the Stop window or shortcut could not be set up");
    };
    let Some(uia) = Uia::attach(target, &control) else {
        return fail("that window is elevated or cannot be controlled");
    };
    let mut ask = Windowed {
        target_title: uia.title(),
    };
    let mut engine = Engine::new(uia, gate);
    if engine.grant(&mut ask, Duration::from_secs(600)).is_err() {
        return fail("not granted");
    }
    let mut printed = 0;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim() == "observe" {
            match engine.observe() {
                Ok(o) => println!("{}", o.to_json()),
                Err(r) => println!("refused:{r:?}"),
            }
        } else if let Some(p) = Proposal::from_json(&line) {
            println!("{}", engine.act(&p, &mut ask).label());
        } else {
            println!("not a proposal");
        }
        for entry in &engine.log()[printed..] {
            eprintln!("{entry}");
        }
        printed = engine.log().len();
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("lictor: only Windows is supported; nothing is observed or controlled");
    std::process::ExitCode::FAILURE
}
