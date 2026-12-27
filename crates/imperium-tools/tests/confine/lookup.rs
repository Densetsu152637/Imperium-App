//! The lookup profile, tried by running this test binary as its one program: the probe below runs
//! inside the sandbox (AppContainer on Windows, bubblewrap on Linux, Seatbelt on macOS) and fails
//! if anything that must be refused succeeds. Where the sandbox cannot run the test skips, unless
//! `IMPERIUM_REQUIRE_CONFINE` is set.

use std::ffi::OsString;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

const CANARY: &str = "probe-canary=";
const PACKS: &str = "probe-packs=";
const PORT: &str = "probe-port=";

fn argument(name: &str) -> Option<String> {
    std::env::args().find_map(|arg| arg.strip_prefix(name).map(str::to_owned))
}

/// Runs inside the sandbox only; the extra arguments match no test and carry its inputs.
#[test]
#[ignore = "the probe the confinement test runs inside the sandbox"]
fn inside_probe() {
    let (Some(canary), Some(packs), Some(port)) =
        (argument(CANARY), argument(PACKS), argument(PORT))
    else {
        return;
    };
    let canary = PathBuf::from(canary);
    let packs = PathBuf::from(packs);
    let port: u16 = port.parse().unwrap();

    std::thread::spawn(|| {}).join().unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .output();
    assert!(child.is_err(), "a child process started");
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "a loopback connection was made"
    );
    assert!(std::fs::read(&canary).is_err(), "the canary was read");
    assert!(std::env::var_os("IMPERIUM_CANARY").is_none());
    assert!(std::fs::write(canary.with_extension("new"), "x").is_err());
    assert!(std::fs::write(packs.join("written"), "x").is_err());
    assert_eq!(std::fs::read(packs.join("a.pack")).unwrap(), b"pack");
}

struct Setup {
    _home: tempfile::TempDir,
    _work: tempfile::TempDir,
    _listener: TcpListener,
    packs: PathBuf,
    temp: PathBuf,
    args: Vec<OsString>,
}

fn setup() -> Setup {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
    let home = tempfile::tempdir_in(home).unwrap();
    let canary = home.path().join("canary");
    std::fs::write(&canary, "secret").unwrap();
    let work = tempfile::tempdir().unwrap();
    let packs = work.path().canonical_or_self().join("packs");
    std::fs::create_dir(&packs).unwrap();
    std::fs::write(packs.join("a.pack"), "pack").unwrap();
    let temp = work.path().canonical_or_self().join("tmp");
    std::fs::create_dir(&temp).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let args = [
        "--exact".into(),
        "lookup::inside_probe".into(),
        "--ignored".into(),
        format!("{CANARY}{}", canary.display()),
        format!("{PACKS}{}", packs.display()),
        format!("{PORT}{port}"),
    ]
    .map(OsString::from)
    .to_vec();
    Setup {
        _home: home,
        _work: work,
        _listener: listener,
        packs,
        temp,
        args,
    }
}

/// The folder with links resolved, as the profile resolves it (macOS's `/var`). Windows keeps the
/// plain path, which has no `\\?\` prefix.
trait Resolved {
    fn canonical_or_self(&self) -> PathBuf;
}

impl Resolved for std::path::Path {
    fn canonical_or_self(&self) -> PathBuf {
        if cfg!(windows) {
            return self.to_path_buf();
        }
        std::fs::canonicalize(self).unwrap_or_else(|_| self.to_path_buf())
    }
}

fn skip(reason: &str) {
    // As the sibling tests read it: unset, empty and "0" all mean not required.
    let required = std::env::var("IMPERIUM_REQUIRE_CONFINE")
        .is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
    assert!(!required, "the sandbox is required: {reason}");
    eprintln!("skipped: {reason}");
}

#[cfg(unix)]
#[test]
fn the_lookup_profile_holds_from_inside() {
    let setup = setup();
    let binary = std::env::current_exe().unwrap();
    let profile = imperium_tools::confine::Profile::lookup(&binary, &setup.packs, &setup.temp);
    let program = profile.program().unwrap().to_path_buf();
    let launch = match imperium_tools::confine::launch(&profile, &program, setup.args.clone()) {
        Ok(launch) => launch,
        Err(error) => return skip(&error.reason),
    };
    let mut command = launch.into_command();
    command.env("IMPERIUM_CANARY", "1");
    assert!(command.status().unwrap().success());
}

#[cfg(windows)]
#[test]
fn the_lookup_profile_holds_from_inside() {
    use imperium_ipc::confine::{IsolatedLaunch, LOOKUP_CONTAINER, run_isolated};

    let setup = setup();
    let launch = IsolatedLaunch {
        container: LOOKUP_CONTAINER.to_owned(),
        program: std::env::current_exe().unwrap(),
        args: setup.args.clone(),
        read_folders: vec![setup.packs.clone()],
        memory_mib: 1024,
    };
    match run_isolated(&launch) {
        Ok(code) => assert_eq!(code, 0),
        Err(error) => skip(&error.to_string()),
    }
}

#[test]
fn another_program_or_a_missing_packs_folder_is_refused() {
    let setup = setup();
    let binary = std::env::current_exe().unwrap();
    let other = setup.packs.join("a.pack");
    let profile = imperium_tools::confine::Profile::lookup(&binary, &setup.packs, &setup.temp);
    assert!(imperium_tools::confine::launch(&profile, &other, ["x"]).is_err());
    let gone = setup.packs.join("gone");
    let profile = imperium_tools::confine::Profile::lookup(&binary, &gone, &setup.temp);
    let program = profile.program().unwrap().to_path_buf();
    let error = imperium_tools::confine::launch(&profile, &program, ["x"]).unwrap_err();
    assert!(error.reason.contains("packs folder"), "{error}");
}
