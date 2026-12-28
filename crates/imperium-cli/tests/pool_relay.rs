//! `imperium pool relay` and pairing through the relay, with the real binary against daemons in
//! this process and the fake relay.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_config::{
    CloudSecret, CloudSecrets, Config, Layer, MemorySecrets, Paths, SecretStore,
};
use imperium_core::pool::{self, CODE_LIFETIME, PairingCode};
use imperium_core::{AccessToken, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_relay_fake::{FakeRelay, Server};

const HOST: &str = "relay.test";
const DEVICE_KEY: &str = "test-device-key";

struct Computer {
    home: tempfile::TempDir,
    daemon: Arc<DaemonState>,
}

/// A signed-in daemon pointed at the fake relay, serving its local socket, with the endpoint file
/// the `imperium` binary finds it by.
fn computer(url: &str) -> Computer {
    let home = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
        .store(CloudSecret::Key, DEVICE_KEY)
        .unwrap();
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let daemon = DaemonState::with_secrets(Paths::under(home.path()), settings, None, secrets);
    daemon.remote().set_relay_for_tests(HOST, url);

    let listener = imperium_ipc::Listener::bind(home.path()).unwrap();
    let token = AccessToken::generate().unwrap();
    let endpoint = DaemonEndpoint {
        url: String::new(),
        token: token.as_str().to_string(),
        pid: std::process::id(),
        socket: Some(listener.address()),
        protocol: PROTOCOL_VERSION,
    };
    tokio::spawn(imperium_core::serve_ipc(
        listener,
        token,
        Arc::clone(&daemon),
        std::future::pending(),
    ));
    let file = Paths::under(home.path()).daemon_endpoint_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, serde_json::to_vec(&endpoint).unwrap()).unwrap();
    Computer { home, daemon }
}

fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_imperium"));
    command
        .args(args)
        .env("IMPERIUM_HOME", home)
        .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
        .env_remove("IMPERIUM_SPAWNED_BY_DAEMON")
        .stdin(Stdio::null());
    command
}

impl Computer {
    async fn run(&self, args: &[&str]) -> Output {
        let mut command = command(self.home.path(), args);
        tokio::task::spawn_blocking(move || command.output().expect("the imperium binary runs"))
            .await
            .unwrap()
    }

    /// What the command prints; it must succeed.
    async fn says(&self, args: &[&str]) -> String {
        let output = self.run(args).await;
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

/// `imperium pool pair` while it waits for its code to be used.
struct Waiting {
    child: Child,
    output: BufReader<ChildStdout>,
    code: String,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Shows a code on `computer`, its addresses replaced by one nothing answers at.
async fn show(computer: &Computer) -> Waiting {
    let mut command = command(
        computer.home.path(),
        &["pool", "pair", "--listen", "127.0.0.1:0"],
    );
    command.stdout(Stdio::piped());
    tokio::task::spawn_blocking(move || {
        let mut child = command.spawn().expect("the imperium binary runs");
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let code = loop {
            let mut line = String::new();
            assert!(output.read_line(&mut line).unwrap() > 0, "no code shown");
            if let Some(code) = line.trim().strip_prefix("imperium pool pair ") {
                break code.to_string();
            }
        };
        let mut code: PairingCode = code.parse().unwrap();
        code.addresses = vec![([127, 0, 0, 1], 1).into()];
        Waiting {
            child,
            output,
            code: code.to_string(),
        }
    })
    .await
    .unwrap()
}

/// What the waiting command printed after its code, once it ended well.
async fn ended(mut waiting: Waiting) -> String {
    tokio::task::spawn_blocking(move || {
        let mut text = String::new();
        waiting.output.read_to_string(&mut text).unwrap();
        assert!(waiting.child.wait().unwrap().success(), "{text}");
        text
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn imperium_pool_pair_works_through_the_relay_and_refuses_a_wrong_or_reused_code() {
    // The test may run under an agent; the gate has its own tests in core.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let relay = FakeRelay::new(HOST);
    relay.add_account(DEVICE_KEY);
    relay.enforce_credit();
    relay.set_now(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    let server = Server::start(relay.clone()).await.unwrap();
    let url = server.daemon_url();
    let worker = computer(&url);
    let sender = computer(&url);
    let third = computer(&url);
    worker.daemon.start_cloud();

    let text = worker.says(&["pool", "relay", "on"]).await;
    assert!(text.contains("imperium phone away on"), "{text}");
    assert!(text.contains("when, and how much"), "{text}");
    worker.says(&["phone", "away", "on"]).await;
    let text = worker.says(&["pool", "relay", "status"]).await;
    assert_eq!(text.trim_end(), "Pooling through the relay is on.");
    sender.says(&["pool", "relay", "on"]).await;
    third.says(&["pool", "relay", "on"]).await;
    // The daemon registers at the relay on its own.
    tokio::time::sleep(Duration::from_secs(1)).await;

    let waiting = show(&worker).await;
    // The same code with the secret of another.
    let mut wrong: PairingCode = waiting.code.parse().unwrap();
    let mut other = pool::begin(
        &third.daemon,
        Some("127.0.0.1:0".parse().unwrap()),
        CODE_LIFETIME,
    )
    .await
    .unwrap();
    std::mem::swap(&mut wrong.secret, &mut other.secret);
    let refused = sender.run(&["pool", "pair", &wrong.to_string()]).await;
    assert!(!refused.status.success(), "{refused:?}");
    let reason = String::from_utf8_lossy(&refused.stderr);
    assert!(reason.contains("relay"), "{reason}");
    let none = "No computers are paired.";
    assert!(sender.says(&["pool", "peers"]).await.contains(none));
    assert!(worker.says(&["pool", "peers"]).await.contains(none));

    let before = relay.recorded().len();
    let code = waiting.code.clone();
    let text = sender.says(&["pool", "pair", &code]).await;
    assert!(text.starts_with("Paired:"), "{text}");
    assert!(relay.recorded().len() > before);
    let text = ended(waiting).await;
    assert!(text.contains("Paired:"), "{text}");
    let status = sender.says(&["pool", "status"]).await;
    assert!(status.contains("through the relay"), "{status}");

    let workers_peers = worker.says(&["pool", "peers"]).await;
    let reused = third.run(&["pool", "pair", &code]).await;
    assert!(!reused.status.success(), "{reused:?}");
    assert!(!reused.stderr.is_empty(), "{reused:?}");
    assert!(third.says(&["pool", "peers"]).await.contains(none));
    let now = worker.says(&["pool", "peers"]).await;
    assert_eq!(now.lines().count(), workers_peers.lines().count(), "{now}");

    let text = sender.says(&["pool", "relay", "off"]).await;
    assert_eq!(text.trim_end(), "Pooling through the relay is off.");
}
