//! `imperium-phone-harness`: a daemon for testing a phone client end to end.
//!
//! It starts a daemon state in a temporary data folder with its phone listener serving TLS
//! (`phone.allow_lan`) on the given address, issues a pairing secret, writes the version 2 pairing
//! link (`imperium-pair:2?u=…&k=…&n=…&s=…&e=…`, which pairs by Noise keys) to stdout and, when asked, to a file,
//! and queues one approval. A phone client pairs with the URI, connects, and answers the
//! approval. The daemon has no local socket and no other client, so an answer can only have come
//! through the phone listener.
//!
//! Exit status: 0 when the approval was approved, 1 when it was denied, 2 when nothing answered
//! it within the timeout, 3 when the harness itself failed (bad arguments, the listener did not
//! start). The pairing link expires two minutes after it is issued, so a client must pair within
//! that time even when the timeout is longer. The temporary data folder holds the listener's
//! private key; it is removed on exit, but a killed run can leave it behind.

#![warn(unreachable_pub)]

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use imperium_phone_link::{NoiseOffer, PairAddress, PairTrust, PairUri, SpkiPin, hex_key};

const EXIT_APPROVED: u8 = 0;
const EXIT_DENIED: u8 = 1;
const EXIT_TIMED_OUT: u8 = 2;
const EXIT_FAILED: u8 = 3;

const DEFAULT_BIND: &str = "127.0.0.1:0";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
/// How long the daemon stays up after the answer, so the phone receives the reply to its
/// `approvals.respond` before the listener goes away.
const LINGER: Duration = Duration::from_secs(1);

const USAGE: &str = "\
usage: imperium-phone-harness [--bind ADDRESS] [--host HOST] [--uri-file PATH] [--timeout SECONDS] [--second-approval SECONDS] [--pet-folder PATH]

Starts a daemon with a TLS phone listener in a temporary data folder, prints a pairing URI
(imperium-pair:2?u=...&k=...&n=...&s=...&e=...) and queues one approval.

  --bind ADDRESS     where the phone listener listens (default 127.0.0.1:0, a free port)
  --host HOST        the host written into the URI (default: the bound IP address; required
                     when ADDRESS is unspecified, such as 0.0.0.0)
  --uri-file PATH    also write the URI to PATH
  --timeout SECONDS  how long to wait for the answer (default 300)
  --second-approval SECONDS
                     queue a second approval this long after the first is answered, then
                     stay up until the timeout; the exit status is still the first answer's

  --pet-folder PATH  load the pets there, celebrate after the answer and wait for a pat

Exit status: 0 approved, 1 denied, 2 timed out, 3 the harness failed.
The pairing link expires two minutes after it is printed.
The temporary data folder, which holds the listener's private key, is removed on exit; a run
that is killed can leave it behind in the system's temporary folder.";

#[derive(Debug, PartialEq, Eq)]
struct Options {
    bind: String,
    host: Option<String>,
    uri_file: Option<PathBuf>,
    timeout: Duration,
    /// Queue a second approval this long after the first is answered.
    second_approval: Option<Duration>,
    /// A folder of pets: the harness then celebrates after the answer and waits for a pat.
    pet_folder: Option<PathBuf>,
}

/// The options, or `None` for `--help`.
fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut options = Options {
        bind: DEFAULT_BIND.to_string(),
        host: None,
        uri_file: None,
        timeout: DEFAULT_TIMEOUT,
        second_approval: None,
        pet_folder: None,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                (name.to_string(), Some(value.to_string()))
            }
            _ => (arg.clone(), None),
        };
        if name == "--help" || name == "-h" {
            return Ok(None);
        }
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match name.as_str() {
            "--bind" => options.bind = value()?,
            "--host" => options.host = Some(value()?),
            "--uri-file" => options.uri_file = Some(PathBuf::from(value()?)),
            "--timeout" => {
                let text = value()?;
                let seconds = text
                    .parse::<u64>()
                    .ok()
                    .filter(|seconds| *seconds > 0)
                    .ok_or_else(|| {
                        format!("--timeout takes a whole number of seconds, not {text:?}")
                    })?;
                options.timeout = Duration::from_secs(seconds);
            }
            "--second-approval" => {
                let text = value()?;
                let seconds = text.parse::<u64>().map_err(|_| {
                    format!("--second-approval takes a whole number of seconds, not {text:?}")
                })?;
                options.second_approval = Some(Duration::from_secs(seconds));
            }
            "--pet-folder" => options.pet_folder = Some(PathBuf::from(value()?)),
            _ => return Err(format!("unknown argument {name:?}")),
        }
    }
    Ok(Some(options))
}

/// A TOML table from `text`.
fn parse_table<T>(text: &str) -> Result<T, String>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    text.parse::<T>()
        .map_err(|error| format!("the phone settings did not parse: {error}"))
}

/// Settings with the phone listener serving TLS on `bind`.
fn settings(bind: &str, pets: Option<&Path>) -> Result<imperium_config::Settings, String> {
    if bind
        .chars()
        .any(|c| c == '"' || c == '\\' || c.is_control())
    {
        return Err(format!("--bind {bind:?} is not an address"));
    }
    let mut text = format!("[phone]\nbind = \"{bind}\"\nallow_lan = true");
    if let Some(folder) = pets {
        // A TOML literal string takes a Windows path as it is.
        let folder = folder.to_str().filter(|path| !path.contains('\''));
        let folder = folder.ok_or("--pet-folder is not a usable path")?;
        text.push_str(&format!("\n[pets]\nenabled = true\nfolders = ['{folder}']"));
    }
    imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("harness".into()),
            parse_table(&text)?,
        ),
    ])
    .settings()
    .map_err(|error| format!("the phone settings are not valid: {error}"))
}

/// The host a phone reaches `bound` by: `host` when given, else the bound IP address.
fn uri_host(bound: SocketAddr, host: Option<&str>) -> Result<String, String> {
    match host {
        Some(host) => Ok(host.to_string()),
        None if bound.ip().is_unspecified() => Err(format!(
            "the listener is bound to {bound}, which no phone can dial: give --host"
        )),
        None => Ok(bound.ip().to_string()),
    }
}

/// Writes `text` and a newline to `path` through a temporary file beside it, so a reader that
/// polls for the file never sees half of it.
fn write_atomically(path: &Path, text: &str) -> Result<(), String> {
    let fail = |error: std::io::Error| format!("could not write {}: {error}", path.display());
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(fail)?;
    writeln!(file, "{text}").map_err(fail)?;
    file.flush().map_err(fail)?;
    file.persist(path).map_err(|error| fail(error.error))?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Approved,
    Denied,
    TimedOut,
}

impl Outcome {
    fn exit_code(self) -> u8 {
        match self {
            Outcome::Approved => EXIT_APPROVED,
            Outcome::Denied => EXIT_DENIED,
            Outcome::TimedOut => EXIT_TIMED_OUT,
        }
    }
}

async fn run(options: Options) -> Result<Outcome, String> {
    let home = tempfile::tempdir()
        .map_err(|error| format!("could not make a temporary data folder: {error}"))?;
    // Secrets in memory only: a paired phone may call `cloud.status` and `cloud.usage`, which
    // must not reach the user's real Imperium Cloud key in the OS keychain.
    let daemon = imperium_core::DaemonState::with_secrets(
        imperium_config::Paths::under(home.path()),
        settings(&options.bind, options.pet_folder.as_deref())?,
        None,
        Arc::new(imperium_config::MemorySecrets::default()),
    );
    if options.pet_folder.is_some() {
        daemon.start_pets();
    }
    let bound = daemon
        .start_phone()
        .await
        .map_err(|error| format!("the phone listener did not start: {error}"))?
        .ok_or("the phone listener is off")?;
    let spki = daemon
        .phone_spki_sha256()
        .ok_or("the phone listener does not serve TLS")?;
    let spki = SpkiPin::parse(&imperium_core::tls_listener::normalise_fingerprint(&spki))
        .map_err(|error| format!("the listener's key hash is not usable: {error}"))?;
    let host = uri_host(bound, options.host.as_deref())?;
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host
    };
    // Refuse a --host the link cannot carry before showing anything.
    let address = PairAddress::parse(&format!("wss://{host}:{}", bound.port()))
        .map_err(|error| format!("--host: {error}"))?;
    let devices = daemon.devices();
    // The code goes live first: the link's secret is beside it and takes its scopes.
    let expires_in = devices.new_code().expires_in_s;
    let (daemon_key, secret) = devices.noise_link(daemon.secrets().as_ref())?;
    let offer = hex_key(&daemon_key)
        .zip(hex_key(&secret))
        .map(|(daemon_key, secret)| NoiseOffer { daemon_key, secret })
        .ok_or("the daemon made a key that is not usable")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| format!("the clock is not usable: {error}"))?
        .as_secs();
    let text = PairUri::new_noise(address, PairTrust::Pinned(spki), offer, now + expires_in)
        .map_err(|error| format!("--host: {error}"))?
        .to_uri();
    if let Some(path) = &options.uri_file {
        write_atomically(path, &text)?;
    }
    {
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{text}")
            .and_then(|()| stdout.flush())
            .map_err(|error| format!("could not write the URI to stdout: {error}"))?;
    }

    let answer = daemon.approvals().request(
        &daemon,
        "phone-harness",
        "The phone harness asks for an answer: approve or deny it from the phone".into(),
    );
    eprintln!(
        "imperium-phone-harness: listening on https://{bound}/; waiting up to {} s for the \
         approval",
        options.timeout.as_secs()
    );
    let outcome = match tokio::time::timeout(options.timeout, answer).await {
        Ok(Ok(true)) => Outcome::Approved,
        Ok(Ok(false)) => Outcome::Denied,
        Ok(Err(_)) => return Err("the approval was dropped without an answer".into()),
        Err(_) => Outcome::TimedOut,
    };
    eprintln!(
        "imperium-phone-harness: {}",
        match outcome {
            Outcome::Approved => "approved",
            Outcome::Denied => "denied",
            Outcome::TimedOut => "timed out",
        }
    );
    if outcome != Outcome::TimedOut {
        if options.pet_folder.is_some() {
            celebrate_until_patted(&daemon, options.timeout).await;
        }
        tokio::time::sleep(LINGER).await;
        if let Some(delay) = options.second_approval {
            tokio::time::sleep(delay).await;
            let second = daemon.approvals().request(
                &daemon,
                "phone-harness",
                "The phone harness asks a second time: leave it waiting".into(),
            );
            eprintln!("imperium-phone-harness: second approval queued");
            // Kept waiting, so that the phone's background check finds it.
            let _ = tokio::time::timeout(options.timeout, second).await;
        }
    }
    drop(daemon);
    drop(home);
    Ok(outcome)
}

/// The phone has answered, so it is connected: celebrates until it pats the pet, or `limit`.
async fn celebrate_until_patted(daemon: &imperium_core::DaemonState, limit: Duration) {
    let Some(pets) = daemon.pets() else {
        eprintln!("imperium-phone-harness: no pet was loaded");
        return;
    };
    let patted = tokio::time::timeout(limit, async {
        loop {
            let shown = pets.state().map(|state| state.animation);
            match shown.as_deref() {
                Some("petted") => return,
                Some("celebrating") => {}
                _ => pets.report(
                    "harness".into(),
                    imperium_pets::PetEvent::Once("celebrating".into()),
                ),
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    let how = if patted.is_ok() {
        "patted"
    } else {
        "not patted"
    };
    eprintln!("imperium-phone-harness: {how}");
}

#[tokio::main]
async fn main() -> ExitCode {
    // The job reads who patted the pet from the log.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .init();
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("imperium-phone-harness: {error}\n\n{USAGE}");
            return ExitCode::from(EXIT_FAILED);
        }
    };
    match run(options).await {
        Ok(outcome) => ExitCode::from(outcome.exit_code()),
        Err(error) => {
            eprintln!("imperium-phone-harness: {error}");
            ExitCode::from(EXIT_FAILED)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Option<Options>, String> {
        parse_args(list.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn arguments_have_defaults_and_both_spellings() {
        let defaults = args(&[]).unwrap().unwrap();
        assert_eq!(defaults.bind, DEFAULT_BIND);
        assert_eq!(defaults.timeout, DEFAULT_TIMEOUT);
        assert_eq!(defaults.uri_file, None);
        let given = args(&[
            "--bind",
            "0.0.0.0:9443",
            "--host=192.168.1.5",
            "--uri-file",
            "uri.txt",
            "--timeout=7",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(
            given,
            Options {
                bind: "0.0.0.0:9443".into(),
                host: Some("192.168.1.5".into()),
                uri_file: Some(PathBuf::from("uri.txt")),
                timeout: Duration::from_secs(7),
                second_approval: None,
                pet_folder: None,
            }
        );
        assert_eq!(args(&["--help"]).unwrap(), None);
        let second = args(&["--second-approval", "20"]).unwrap().unwrap();
        assert_eq!(second.second_approval, Some(Duration::from_secs(20)));
        assert!(args(&["--second-approval", "soon"]).is_err());
    }

    #[test]
    fn bad_arguments_are_refused() {
        for bad in [
            &["--timeout"][..],
            &["--timeout", "0"],
            &["--timeout", "soon"],
            &["--bind"],
            &["--port", "1"],
            &["extra"],
        ] {
            assert!(args(bad).is_err(), "{bad:?}");
        }
        assert!(settings("127.0.0.1:0\"\nallow_lan = false", None).is_err());
    }

    #[test]
    fn an_unspecified_bind_needs_a_host() {
        let any: SocketAddr = "0.0.0.0:9443".parse().unwrap();
        assert!(uri_host(any, None).is_err());
        assert_eq!(uri_host(any, Some("10.0.0.2")).unwrap(), "10.0.0.2");
        let loopback: SocketAddr = "127.0.0.1:9443".parse().unwrap();
        assert_eq!(uri_host(loopback, None).unwrap(), "127.0.0.1");
    }

    #[test]
    fn the_uri_file_is_written_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("uri.txt");
        write_atomically(&path, "imperium-pair:2?a").unwrap();
        write_atomically(&path, "imperium-pair:2?b").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "imperium-pair:2?b\n"
        );
    }
}
