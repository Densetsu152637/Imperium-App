//! `imperium cas`: the Python environment of the exact calculator.

use clap::Subcommand;
use imperium_config::Paths;
use imperium_local::cas_env::{self, Outcome, Pins};
use imperium_local::searxng_env::{HttpFetch, SystemRunner};
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Subcommand)]
pub(crate) enum CasCommand {
    /// Show whether the calculator's environment is set up.
    Status,
    /// Set up the calculator's environment; asks first and shows the size, source and folder.
    Setup {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Remove the environment and the approval to set it up.
    Remove {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
}

/// Whether the user agreed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Consent {
    Yes,
    No,
    /// Nobody can be asked.
    Unasked,
}

/// `--yes`, or a `y` typed at a terminal. Nothing else is a yes.
fn consent(yes: bool, terminal: bool, input: &mut dyn BufRead, question: &str) -> Consent {
    if yes {
        return Consent::Yes;
    }
    if !terminal {
        return Consent::Unasked;
    }
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if input.read_line(&mut answer).is_err() {
        return Consent::No;
    }
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Consent::Yes
    } else {
        Consent::No
    }
}

fn offer(data_dir: &Path, pins: &Pins) -> String {
    format!(
        "The exact calculator needs its own Python.\n  size:   {}\n  source: {} (uv {})\n  \
         folder: {}",
        cas_env::SIZE,
        cas_env::SOURCE,
        pins.uv_version,
        cas_env::root(data_dir).display()
    )
}

/// Asks, then runs `install` only after a yes.
fn setup_after_consent(
    data_dir: &Path,
    pins: &Pins,
    consent: Consent,
    install: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    match consent {
        Consent::Yes => install(),
        Consent::No => {
            cas_env::decline(data_dir).map_err(anyhow::Error::msg)?;
            println!("Nothing was set up.");
            Ok(())
        }
        Consent::Unasked => anyhow::bail!(
            "{}\nNothing was changed. Run `imperium cas setup --yes` to agree.",
            offer(data_dir, pins)
        ),
    }
}

fn install(data_dir: &Path, pins: &Pins) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let started = Arc::new(AtomicBool::new(false));
    let outcome = runtime.block_on(async {
        let handle = tokio::runtime::Handle::current();
        let (data, pins, flag) = (data_dir.to_path_buf(), pins.clone(), Arc::clone(&started));
        let work = tokio::task::spawn_blocking(move || -> Result<Outcome, String> {
            let fetch = HttpFetch::new(handle)?;
            let runner = SystemRunner {
                timeout: cas_env::TIMEOUT,
            };
            let tools = cas_env::Tools {
                fetch: &fetch,
                runner: &runner,
                vars: std::env::vars().collect(),
                grant: &cas_env::grant,
            };
            cas_env::setup(&data, &pins, &tools, &mut |line| {
                flag.store(true, Ordering::SeqCst);
                eprintln!("{line}");
            })
        });
        tokio::select! {
            result = work => result.map_err(anyhow::Error::from),
            _ = tokio::signal::ctrl_c() => {
                if started.load(Ordering::SeqCst) {
                    cas_env::discard_interrupted(data_dir);
                }
                eprintln!("Interrupted.");
                std::process::exit(130)
            }
        }
    })?;
    match outcome.map_err(anyhow::Error::msg)? {
        Outcome::Unchanged => println!("Already set up; nothing changed."),
        Outcome::Updated => println!("The calculator's code was updated; nothing was downloaded."),
        Outcome::Built => println!("The exact calculator is set up."),
    }
    Ok(())
}

/// Runs one `imperium cas` subcommand.
pub(crate) fn run(command: CasCommand) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let data_dir = paths.data_dir();
    let pins =
        Pins::current().ok_or_else(|| anyhow::anyhow!("uv publishes no build for this machine"))?;
    let terminal = std::io::stdin().is_terminal();
    let input = &mut std::io::stdin().lock();
    match command {
        CasCommand::Status => {
            println!("{}", cas_env::status(data_dir, &pins).describe());
            Ok(())
        }
        CasCommand::Setup { yes } => {
            if matches!(cas_env::status(data_dir, &pins), cas_env::Status::Ready(_)) {
                println!("Already set up; nothing changed.");
                return Ok(());
            }
            if !yes && terminal {
                eprintln!("{}", offer(data_dir, &pins));
            }
            let consent = consent(yes, terminal, input, "Set it up?");
            setup_after_consent(data_dir, &pins, consent, || install(data_dir, &pins))
        }
        CasCommand::Remove { yes } => {
            match consent(yes, terminal, input, "Remove the calculator's environment?") {
                Consent::Yes => {
                    cas_env::remove(data_dir).map_err(anyhow::Error::msg)?;
                    println!("Removed.");
                    Ok(())
                }
                Consent::No => Ok(()),
                Consent::Unasked => {
                    anyhow::bail!("nothing was removed; run `imperium cas remove --yes`")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pins() -> Pins {
        Pins {
            uv_version: "0.14.0".into(),
            target: "t".into(),
            uv_sha256: String::new(),
        }
    }

    #[test]
    fn cas_only_a_yes_is_a_yes() {
        let ask = |yes, terminal, text: &str| consent(yes, terminal, &mut text.as_bytes(), "?");
        assert_eq!(ask(true, false, ""), Consent::Yes);
        assert_eq!(ask(false, true, "y\n"), Consent::Yes);
        assert_eq!(ask(false, true, "\n"), Consent::No);
        assert_eq!(ask(false, true, ""), Consent::No);
        assert_eq!(ask(false, false, "y\n"), Consent::Unasked);
    }

    #[test]
    fn cas_nothing_is_installed_before_the_yes() {
        let data = tempfile::tempdir().unwrap();
        let never = || -> anyhow::Result<()> { panic!("installed without a yes") };
        let error = setup_after_consent(data.path(), &pins(), Consent::Unasked, never).unwrap_err();
        let text = error.to_string();
        assert!(text.contains(cas_env::SIZE) && text.contains("pypi.org"));
        assert!(text.contains(&cas_env::root(data.path()).display().to_string()));
        assert!(!cas_env::root(data.path()).exists());
        setup_after_consent(data.path(), &pins(), Consent::No, never).unwrap();
        assert_eq!(
            cas_env::status(data.path(), &pins()),
            cas_env::Status::Declined
        );
    }
}
