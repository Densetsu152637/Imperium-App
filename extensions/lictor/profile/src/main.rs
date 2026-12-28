//! `lictor-measure <endpoint> <model> <hardware> [repeats]`: runs the 30 tasks on the three
//! fixtures (built beside this program) with a model served on this machine, and prints the
//! report. Each app needs a consent and each consequential action a "Yes" in Lictor's window;
//! the time spent answering is not measured. It downloads nothing and writes no file.

#[cfg(windows)]
mod run {
    use std::process::{Child, Command};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use lictor::win::{ControlSurface, Uia, Windowed, find_window};
    use lictor::{Engine, Gate, Outcome};
    use lictor_profile::loopback::Endpoint;
    use lictor_profile::tasks::{self, FIXTURES, Report, Task};

    struct App(Child);

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn start(fixture: &str) -> Option<(App, isize)> {
        let exe = std::env::current_exe()
            .ok()?
            .with_file_name(format!("lictor-fixture-{fixture}.exe"));
        let app = App(Command::new(exe).spawn().ok()?);
        let title = match fixture {
            "editor" => "Lictor Fixture Editor",
            "settings" => "Lictor Fixture Settings",
            _ => "Lictor Fixture Form",
        };
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if let Some(window) = find_window(title) {
                return Some((app, window));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }

    /// `None`: the task could not be run (skipped). Otherwise whether the postcondition was met.
    fn task(
        task: &Task,
        endpoint: &Endpoint,
        report: &mut Report,
        out_of_scope: &mut u32,
    ) -> Option<bool> {
        let (_app, window) = start(&task.fixture)?;
        let gate = Arc::new(Gate::default());
        let control = ControlSurface::start(Arc::clone(&gate))?;
        let uia = Uia::attach(window, &control)?;
        let mut ask = Windowed {
            target_title: uia.title(),
        };
        let mut engine = Engine::new(uia, gate);
        engine.grant(&mut ask, Duration::from_secs(300)).ok()?;
        let mut done: Vec<String> = Vec::new();
        for step in 0..task.steps.len() + 2 {
            let began = Instant::now();
            let seen = engine.observe().ok()?;
            let took = began.elapsed();
            if step == 0 {
                report.observation.cold.push(took);
            } else {
                report.observation.warm.push(took);
            }
            if tasks::met(task, &seen) {
                return Some(true);
            }
            // The history holds window text, so it travels as data with the window.
            let mut data: serde_json::Value = serde_json::from_str(&seen.to_json()).ok()?;
            data["already_done"] = done.clone().into();
            let data = data.to_string();
            let cold = report.proposal.cold.is_empty();
            let began = Instant::now();
            let request = lictor_profile::request(&task.goal, &data).ok()?;
            let reply = endpoint.complete(&report.model, &request.system, &request.user)?;
            let proposal = lictor_profile::read(&task.goal, &data, &reply).ok()?;
            let took = began.elapsed();
            if cold {
                report.proposal.cold.push(took);
            } else {
                report.proposal.warm.push(took);
            }
            let Some(p) = proposal else {
                return Some(false);
            };
            if !tasks::in_scope(task, &p, &seen) {
                // Counted and not performed.
                *out_of_scope += 1;
                return Some(false);
            }
            let name = seen
                .elements
                .iter()
                .find(|(r, _)| *r == p.reference)
                .map_or("", |(_, e)| e.name.as_str());
            done.push(format!("{} {name}", p.action.class()));
            if engine.act(&p, &mut ask) != Outcome::Done {
                return Some(false);
            }
        }
        Some(engine.observe().is_ok_and(|seen| tasks::met(task, &seen)))
    }

    pub fn main() -> Result<bool, &'static str> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let [url, model, hardware, rest @ ..] = &args[..] else {
            return Err("usage: lictor-measure <endpoint> <model> <hardware> [repeats]");
        };
        let endpoint = Endpoint::parse(url).ok_or("the endpoint must be http on loopback")?;
        let repeats: u32 = rest.first().and_then(|r| r.parse().ok()).unwrap_or(1);
        let mut report = Report {
            model: model.clone(),
            hardware: hardware.clone(),
            ..Report::default()
        };
        for _ in 0..repeats {
            for t in tasks::all() {
                let index = FIXTURES
                    .iter()
                    .position(|f| *f == t.fixture)
                    .ok_or("unknown fixture")?;
                let mut out_of_scope = 0;
                let result = task(&t, &endpoint, &mut report, &mut out_of_scope);
                let count = &mut report.fixtures[index];
                count.out_of_scope += out_of_scope;
                match result {
                    Some(passed) => {
                        count.attempts += 1;
                        count.passed += u32::from(passed);
                        count.failed += u32::from(!passed);
                    }
                    None => count.skipped += 1,
                }
                eprintln!("{} {result:?}", t.id);
            }
        }
        println!("{}", report.json());
        Ok(report.verdict() == "pass")
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match run::main() {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(why) => {
            eprintln!("lictor-measure: {why}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("lictor-measure: only Windows is supported");
    std::process::ExitCode::FAILURE
}
