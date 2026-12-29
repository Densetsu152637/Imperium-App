//! Two daemons on loopback hand a session over and bring it back, over TLS and over a plain
//! socket that stands for a forwarded one; the far side restarted between every step; and what
//! the far side and the way back hold of the secrets in the conversation.
#![cfg(feature = "handover")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use imperium_client::Client;
use imperium_config::{DirectorySecrets, Paths};
use imperium_core::remote_tls;
use imperium_core::{AccessToken, Connection, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::methods::{
    HandoverActivate, HandoverDecide, HandoverDecideParams, HandoverFreeze, HandoverHello,
    HandoverPeerParams, HandoverPut, HandoverPutParams, HandoverRelease, HandoverState,
    HandoverStateCall, Peer,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::Notify;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Shaped as a GitHub token, so the matcher masks it without knowing it.
fn planted(tag: &str) -> String {
    format!("ghp_{tag}q7R2mK9xT4vB8nW3pL6sD1fG5hJ0zC4yU8e")[..40].to_string()
}

fn secret_file(folder: &Path, name: &str, value: &str) {
    std::fs::create_dir_all(folder).unwrap();
    let file = folder.join(name);
    std::fs::write(&file, value).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn daemon(home: &Path, model: &str, server: bool, extra: &str) -> Arc<DaemonState> {
    daemon_with(home, model, "fake:m", server, extra)
}

fn daemon_with(
    home: &Path,
    model: &str,
    default: &str,
    server: bool,
    extra: &str,
) -> Arc<DaemonState> {
    let marker = home
        .join("secrets")
        .join("restore-marker")
        .display()
        .to_string()
        .replace('\\', "/");
    let mut settings = crate::common::config::settings(format!(
        "[models]\ndefault = \"{default}\"\n[endpoints.fake]\nbase_url = \"{model}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [handover]\naccept = {server}\nmarker_file = \"{marker}\"\n{extra}"
    ));
    settings.daemon.server = server;
    settings.secrets.store = imperium_config::SecretsStore::Directory;
    settings.secrets.directory = home.join("secrets");
    DaemonState::with_secrets(
        Paths::under(home),
        settings,
        None,
        Arc::new(DirectorySecrets::new(home.join("secrets"))),
    )
}

/// The far side on a plain loopback socket: what an SSH forward shows the home daemon.
struct Far {
    state: Arc<DaemonState>,
    endpoint: DaemonEndpoint,
    stop: tokio::sync::oneshot::Sender<()>,
}

impl Far {
    async fn start(dir: &Path, model: &str) -> Far {
        Far::start_with(dir, model, "fake:m").await
    }

    async fn start_with(dir: &Path, model: &str, default: &str) -> Far {
        let state = daemon_with(dir, model, default, true, "");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let token = AccessToken::generate().unwrap();
        let endpoint: DaemonEndpoint = serde_json::from_value(json!({
            "url": format!("ws://{address}/rpc"),
            "token": token.as_str(),
            "pid": 1,
            "protocol": PROTOCOL_VERSION,
        }))
        .unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(imperium_core::serve(
            listener,
            token,
            Arc::clone(&state),
            async move {
                let _ = stopped.await;
            },
        ));
        Far {
            state,
            endpoint,
            stop,
        }
    }

    /// Stops it and starts another daemon on the same folder, as after a kill.
    async fn restart(self, dir: &Path, model: &str) -> Far {
        let _ = self.stop.send(());
        Far::start(dir, model).await
    }

    async fn client(&self) -> Client {
        let us = Peer {
            name: "test".into(),
            version: "0".into(),
        };
        Client::connect_pinned(&self.endpoint, None, us)
            .await
            .unwrap()
    }
}

fn save_remote(home: &Path, record: &Value) {
    let folder = Paths::under(home).data_dir().join("remotes");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("srv.json"), record.to_string()).unwrap();
}

async fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    crate::common::rpc::reply_result_20(connection, 2, method, params).await
}

/// The files under `dir` that hold `needle`, leaving out the secret store.
fn holding(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if entry.file_name() != "secrets" {
                found.extend(holding(&path, needle));
            }
        } else if std::fs::read(&path)
            .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(needle))
        {
            found.push(path);
        }
    }
    found
}

/// A home daemon with one session that has said `prompt`; its id.
async fn session_at_home(
    home: &Path,
    project: &Path,
    model: &str,
    prompt: &str,
) -> (Arc<DaemonState>, String) {
    let state = daemon(home, model, false, "");
    let (session, _events) = state
        .create_session(&project.display().to_string(), None)
        .unwrap();
    crate::common::events::finish_turn(&session, prompt).await;
    let id = session.id().to_string();
    // The engine clears turn_message before replacing the conversation and appending the
    // turn index. Both are part of the preview revision, so wait for the saved first turn.
    let journal = state
        .data_dir()
        .join("sessions")
        .join(format!("{id}.jsonl"));
    let index = imperium_engine::turns_path(&journal);
    tokio::time::timeout(Duration::from_secs(60), async {
        while !std::fs::read(&index).is_ok_and(|bytes| bytes.ends_with(b"\n")) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first turn is saved before the handover preview");
    // Titled by the user, so that the title generated after the turn does not change the
    // session between a preview and the send that must match it.
    state.set_title(&id, "Handed over", true).unwrap();
    (state, id)
}

/// A forward to `to` that, once `hold` is set, keeps back the next answer to `handover.hello`
/// until `release` is told, and tells `held` that it has it.
async fn slow_hello(
    to: String,
    hold: Arc<AtomicBool>,
    held: Arc<Notify>,
    release: Arc<Notify>,
) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (near, _) = listener.accept().await.unwrap();
            let far = tokio::net::TcpStream::connect(&to).await.unwrap();
            let (hold, held, release) = (hold.clone(), held.clone(), release.clone());
            tokio::spawn(async move {
                let (mut near_in, mut near_out) = near.into_split();
                let (mut far_in, mut far_out) = far.into_split();
                tokio::spawn(async move { tokio::io::copy(&mut near_in, &mut far_out).await });
                let mut buffer = vec![0; 65536];
                while let Ok(read @ 1..) = far_in.read(&mut buffer).await {
                    let bytes = &buffer[..read];
                    if String::from_utf8_lossy(bytes).contains("\"accepts\"")
                        && hold.swap(false, Ordering::SeqCst)
                    {
                        held.notify_one();
                        release.notified().await;
                    }
                    if near_out.write_all(bytes).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    address
}

/// The checks of a hand-over are made again after the other computer has answered: a turn that
/// came while it was slow to answer keeps the session here.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_while_the_other_computer_answers_stops_the_hand_over() {
    let model = crate::common::http::record_system_prompt(Arc::default()).await;
    let (home, project, there) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let far = Far::start(there.path(), &model).await;
    let mut record = serde_json::to_value(&far.endpoint).unwrap();
    let url = record["url"].as_str().unwrap().to_string();
    let to = url
        .trim_start_matches("ws://")
        .trim_end_matches("/rpc")
        .to_string();
    let hold = Arc::new(AtomicBool::new(false));
    let (held, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let through = slow_hello(to, hold.clone(), held.clone(), release.clone()).await;
    record["url"] = json!(format!("ws://{through}/rpc"));
    save_remote(home.path(), &record);
    let (state, id) = session_at_home(home.path(), project.path(), &model, "hello").await;
    let mut connection = crate::common::rpc::user_connection(&state, PROTOCOL_VERSION.minor);
    let preview = call(
        &mut connection,
        "handover.preview",
        json!({"session_id": id, "remote": "srv", "files": false}),
    )
    .await
    .unwrap();

    hold.store(true, Ordering::SeqCst);
    let session = state.session(&id).unwrap();
    let start = call(
        &mut connection,
        "handover.start",
        json!({"session_id": id, "remote": "srv", "files": false, "token": preview["token"]}),
    );
    let meanwhile = async {
        held.notified().await;
        crate::common::events::finish_turn(&session, "one more thing").await;
        release.notify_one();
    };
    let (started, ()) = tokio::join!(start, meanwhile);

    let refused = started.expect_err("the session changed while the other computer answered");
    assert!(refused.contains("look at the preview again"), "{refused}");
    assert!(far.state.session(&id).is_none(), "nothing went over");
    crate::common::events::finish_turn(&session, "it still runs here").await;
}

async fn hand_over_and_back(tls: bool) {
    let model = crate::common::http::record_system_prompt(Arc::default()).await;
    let (home, project, there) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (sent_secret, far_secret) = (planted("Aa"), planted("Bb"));

    // The far side.
    let (far_state, _listener, _plain) = if tls {
        secret_file(
            &there.path().join("secrets"),
            "imperium-remote-token",
            TOKEN,
        );
        let state = daemon(
            there.path(),
            &model,
            true,
            "[remote.tls]\nlisten = \"127.0.0.1:0\"",
        );
        let listener = remote_tls::start(&state)
            .await
            .unwrap()
            .expect("listen is set");
        save_remote(
            home.path(),
            &json!({
                "url": format!("wss://{}/rpc", listener.address()),
                "pid": 1,
                "protocol": PROTOCOL_VERSION,
                "pin": listener.pin(),
            }),
        );
        secret_file(&home.path().join("secrets"), "remote.srv.token", TOKEN);
        (state, Some(listener), None)
    } else {
        let far = Far::start(there.path(), &model).await;
        save_remote(home.path(), &serde_json::to_value(&far.endpoint).unwrap());
        (Arc::clone(&far.state), None, Some(far))
    };

    let prompt = format!("remember {sent_secret} from home");
    let (state, id) = session_at_home(home.path(), project.path(), &model, &prompt).await;
    let mut connection = crate::common::rpc::user_connection(&state, PROTOCOL_VERSION.minor);
    let preview = call(
        &mut connection,
        "handover.preview",
        json!({"session_id": id, "remote": "srv", "files": false}),
    )
    .await
    .unwrap();
    let started = call(
        &mut connection,
        "handover.start",
        json!({"session_id": id, "remote": "srv", "files": false, "token": preview["token"]}),
    )
    .await
    .unwrap();
    assert_eq!(started["state"], "active", "{started}");
    let refused = call(
        &mut connection,
        "session.send",
        json!({"session_id": id, "text": "still here?"}),
    )
    .await;
    assert!(refused.is_err(), "home ran a session it handed over");
    for method in [
        "session.review_pull_request",
        "session.declassify",
        "workflows.run",
    ] {
        let refused = call(&mut connection, method, json!({"session_id": id})).await;
        assert!(refused.unwrap_err().contains("runs on"), "{method}");
    }

    // The far side goes on by itself.
    let far_session = far_state.session(&id).expect("the session runs there");
    let prompt = format!("far-only words and {far_secret}");
    crate::common::events::finish_turn(&far_session, &prompt).await;
    assert_eq!(
        holding(there.path(), &sent_secret),
        Vec::<PathBuf>::new(),
        "a secret went over"
    );

    // The same daemon brings it back, with the session still loaded.
    let back = call(
        &mut connection,
        "handover.bring_back",
        json!({"session_id": id, "epoch": 0}),
    )
    .await
    .unwrap();
    assert_eq!(back["state"], "returned", "{back}");
    assert!(!holding(home.path(), "far-only words").is_empty());
    assert_eq!(
        holding(home.path(), &far_secret),
        Vec::<PathBuf>::new(),
        "a secret came back"
    );
    assert!(state.session(&id).is_some(), "it is loaded at home again");
    // A second hand-over waits for the first copy to be closed, which therefore still can be.
    let again = call(
        &mut connection,
        "handover.start",
        json!({"session_id": id, "remote": "srv", "files": false, "token": preview["token"]}),
    )
    .await;
    assert!(again.unwrap_err().contains("close the copy"));
    let closed = call(
        &mut connection,
        "handover.close",
        json!({"session_id": id, "epoch": 0}),
    )
    .await
    .unwrap();
    assert_eq!(closed["state"], "closed", "{closed}");
    assert!(far_state.session(&id).is_none(), "the far copy is erased");
    assert_eq!(
        holding(there.path(), "far-only words"),
        Vec::<PathBuf>::new(),
        "the erased copy left its text behind"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_goes_over_tls_and_comes_back() {
    hand_over_and_back(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_goes_over_a_forwarded_socket_and_comes_back() {
    hand_over_and_back(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_far_side_killed_between_any_two_steps_goes_on_from_there() {
    let model = crate::common::http::record_system_prompt(Arc::default()).await;
    let (home, project, there) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (state, id) = session_at_home(home.path(), project.path(), &model, "hello").await;
    let mut connection = crate::common::rpc::user_connection(&state, PROTOCOL_VERSION.minor);
    let mut bundle = Value::Null;
    for dry_run in [true, false] {
        bundle = call(
            &mut connection,
            "session.bundle",
            json!({"session_id": id, "dry_run": dry_run}),
        )
        .await
        .unwrap();
    }
    let bytes = std::fs::read(bundle["file"]["path"].as_str().unwrap()).unwrap();
    let put = HandoverPutParams {
        files: false,
        left_out: Vec::new(),
        session_id: id.clone(),
        epoch: 1,
        offset: 0,
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        last: true,
    };
    let about = HandoverPeerParams {
        session_id: id.clone(),
        epoch: 1,
    };

    // A far side whose default is a hosted model that never read this conversation takes nothing.
    let elsewhere = tempfile::tempdir().unwrap();
    let other = Far::start_with(elsewhere.path(), &model, "fake:other").await;
    let refused = other
        .client()
        .await
        .call::<HandoverPut>(put.clone())
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("hosted model"), "{refused}");

    let far = Far::start(there.path(), &model).await;
    let mut client = far.client().await;
    assert!(
        client
            .call::<HandoverHello>(about.clone())
            .await
            .unwrap()
            .accepts
    );
    client.call::<HandoverPut>(put.clone()).await.unwrap();

    // Killed once staged: it cannot run, and the piece may be sent again.
    let far = far.restart(there.path(), &model).await;
    let mut client = far.client().await;
    let staged = client
        .call::<HandoverStateCall>(about.clone())
        .await
        .unwrap();
    assert_eq!(staged.state, HandoverState::Receiving);
    assert!(far.state.session(&id).is_none());
    client.call::<HandoverPut>(put.clone()).await.unwrap();
    let active = client
        .call::<HandoverActivate>(about.clone())
        .await
        .unwrap();
    assert_eq!(active.state, HandoverState::Active);

    // Killed once active: a repeated activate changes nothing, a repeated upload is refused.
    let far = far.restart(there.path(), &model).await;
    let mut client = far.client().await;
    let active = client
        .call::<HandoverActivate>(about.clone())
        .await
        .unwrap();
    assert_eq!(active.state, HandoverState::Active);
    assert!(client.call::<HandoverPut>(put).await.is_err());
    let frozen = client.call::<HandoverFreeze>(about.clone()).await.unwrap();
    assert_eq!(frozen.state, HandoverState::Frozen);

    // Killed once frozen: it stays frozen until home releases it.
    let far = far.restart(there.path(), &model).await;
    let mut client = far.client().await;
    let frozen = client.call::<HandoverFreeze>(about.clone()).await.unwrap();
    assert_eq!(frozen.state, HandoverState::Frozen);
    // A release is home's new epoch: the frozen one is not taken for it.
    let stale = client.call::<HandoverRelease>(about.clone()).await.unwrap();
    assert_eq!(stale.state, HandoverState::Frozen);
    let release = HandoverPeerParams { epoch: 2, ..about };
    let released = client.call::<HandoverRelease>(release).await.unwrap();
    assert_eq!(released.state, HandoverState::Active);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_caller_settles_nothing_on_a_server() {
    let there = tempfile::tempdir().unwrap();
    secret_file(
        &there.path().join("secrets"),
        "imperium-remote-token",
        TOKEN,
    );
    let state = daemon(
        there.path(),
        "http://127.0.0.1:9/v1",
        true,
        "[remote.tls]\nlisten = \"127.0.0.1:0\"",
    );
    state.treat_every_caller_as_the_user_for_tests(true);
    let listener = remote_tls::start(&state)
        .await
        .unwrap()
        .expect("listen is set");
    let us = Peer {
        name: "test".into(),
        version: "0".into(),
    };
    let pin = listener.pin().parse().unwrap();
    let url = format!("wss://{}/rpc", listener.address());
    let mut client = Client::connect_tls(&url, Some(pin), TOKEN, us)
        .await
        .unwrap();
    let refused = client
        .call::<HandoverDecide>(HandoverDecideParams {
            session_id: "s1".into(),
            choice: "erase".into(),
        })
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("operator"), "{refused}");
}

/// A session handed over to `far` by the returned home daemon.
async fn handed_over(
    home: &Path,
    project: &Path,
    model: &str,
    far: &Far,
) -> (Arc<DaemonState>, Connection, String) {
    save_remote(home, &serde_json::to_value(&far.endpoint).unwrap());
    let (state, id) = session_at_home(home, project, model, "over there").await;
    let mut connection = crate::common::rpc::user_connection(&state, PROTOCOL_VERSION.minor);
    let params = json!({"session_id": id, "remote": "srv", "files": false});
    let preview = call(&mut connection, "handover.preview", params.clone())
        .await
        .unwrap();
    let mut params = params;
    params["token"] = preview["token"].clone();
    let started = call(&mut connection, "handover.start", params)
        .await
        .unwrap();
    assert_eq!(started["state"], "active", "{started}");
    (state, connection, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_idle_handed_over_session_is_resumed_after_a_restart() {
    let model = crate::common::http::record_system_prompt(Arc::default()).await;
    let (home, project, there) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let far = Far::start(there.path(), &model).await;
    let (_state, _connection, id) = handed_over(home.path(), project.path(), &model, &far).await;
    let journal = Paths::under(there.path())
        .data_dir()
        .join("sessions")
        .join(format!("{id}.jsonl"));
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 86_400);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&journal)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let far = far.restart(there.path(), &model).await;
    far.state.resume_sessions();
    assert!(far.state.session(&id).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_staged_copy_that_expired_is_not_reported_as_running() {
    let model = crate::common::http::record_system_prompt(Arc::default()).await;
    let (home, project, there) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let far = Far::start(there.path(), &model).await;
    let (state, mut connection, id) = handed_over(home.path(), project.path(), &model, &far).await;
    // As if the activation had been lost and the staged copy had expired.
    let path = Paths::under(there.path())
        .data_dir()
        .join("handover")
        .join(format!("{id}.json"));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["state"] = json!({"far": {"tombstone": "never_activated"}});
    std::fs::write(&path, record.to_string()).unwrap();
    let again = call(
        &mut connection,
        "handover.start",
        json!({"session_id": id, "remote": "srv", "files": false}),
    )
    .await
    .unwrap();
    assert_eq!(again["state"], "cancelled", "{again}");
    call(
        &mut connection,
        "session.send",
        json!({"session_id": id, "text": "go on here"}),
    )
    .await
    .expect("the session runs at home again");
    drop(state);
}
