//! The daemon's pet as its clients see it: a paired phone and a local client get the same
//! `pet.state` with the daemon's clock, and requests and schedules outside any session move it.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use imperium_api::time::unix_ms;
use imperium_core::{AccessToken, Connection, DaemonState};
use imperium_pets::PetEvent;
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::{Notification, Outcome};
use imperium_protocol::methods::PET_STATE;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A daemon in `home` that shows Pixel Clawd; its pet starts with `start_pets`.
fn daemon(home: &tempfile::TempDir, sleep_after_minutes: u64, extra: &str) -> Arc<DaemonState> {
    let pets = concat!(env!("CARGO_MANIFEST_DIR"), "/../../pets").replace('\\', "/");
    let config = format!(
        r#"
        [memory]
        enabled = false
        [phone]
        bind = "127.0.0.1:0"
        [pets]
        pet = "pixel-clawd"
        folders = ["{pets}"]
        sleep_after_minutes = {sleep_after_minutes}
        fidget = false
        {extra}
        "#
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home.path()), settings, None)
}

/// The next animation the pet changes to.
async fn next_animation(notices: &mut broadcast::Receiver<Notification>) -> String {
    let next = async {
        loop {
            let notice = notices.recv().await.unwrap();
            if notice.method == PET_STATE {
                return notice.params["animation"].as_str().unwrap().to_string();
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), next)
        .await
        .expect("a pet.state within 20 s")
}

/// Skips changes until the pet shows `animation`.
async fn until(notices: &mut broadcast::Receiver<Notification>, animation: &str) {
    while next_animation(notices).await != animation {}
}

async fn connect(url: String, token: &str) -> Socket {
    let mut request = url.into_client_request().unwrap();
    let bearer = format!("Bearer {token}").parse().unwrap();
    request.headers_mut().insert("Authorization", bearer);
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let hello = json!({"client": {"name": "test", "version": "0"}, "protocol": PROTOCOL_VERSION});
    let reply = call(&mut socket, 1, "system.handshake", hello).await;
    assert!(reply["result"].is_object(), "{reply}");
    socket
}

async fn next(socket: &mut Socket) -> Value {
    let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
        .await
        .expect("a message within 10 s")
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn call(socket: &mut Socket, id: u64, method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .unwrap();
    loop {
        let value = next(socket).await;
        if value["id"] == id {
            return value;
        }
    }
}

/// The next `pet.state` of `animation`, checked against this test's clock.
async fn pet_state(socket: &mut Socket, animation: &str) -> Value {
    loop {
        let value = next(socket).await;
        if value["method"] == PET_STATE && value["params"]["animation"] == animation {
            assert_on_the_clock(&value["params"]);
            return value["params"].clone();
        }
    }
}

fn assert_on_the_clock(state: &Value) {
    let sent = state["now_unix_ms"].as_u64().expect("the daemon's clock");
    assert!(unix_ms().abs_diff(sent) <= 1_000, "{state}");
    assert!(state["since_unix_ms"].as_u64().unwrap() <= sent, "{state}");
}

#[tokio::test]
async fn a_phone_and_a_local_client_get_the_same_state_and_the_daemons_clock() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(&home, 5, "");
    let mut notices = daemon.announcements();
    daemon.start_pets();
    until(&mut notices, "idle").await;

    let phones = daemon.start_phone().await.unwrap().unwrap();
    let code = daemon.devices().new_code().code;
    let paired: Value = reqwest::Client::new()
        .post(format!("http://{phones}/pair"))
        .header("Origin", format!("http://{phones}"))
        .json(&json!({"code": code, "name": "Phone"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap();
    let mut phone = connect(format!("ws://{phones}/rpc"), token).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(imperium_core::serve(
        listener,
        AccessToken::from("secret".to_string()),
        Arc::clone(&daemon),
        std::future::pending(),
    ));
    let mut local = connect(format!("ws://{address}/rpc"), "secret").await;

    // With the default topics.
    let pets = daemon.pets().unwrap();
    pets.report("user".into(), PetEvent::Once("petted".into()));
    let seen = pet_state(&mut phone, "petted").await;
    assert_eq!(pet_state(&mut local, "petted").await, seen);

    // `pet.list` gives a client that connects later the same animation and the clock of now.
    let listed = call(&mut phone, 2, "pet.list", json!({})).await;
    assert_on_the_clock(&listed["result"]["state"]);

    // With a choice that names it.
    until(&mut notices, "petted").await;
    until(&mut notices, "idle").await;
    let topics = json!({"topics": [PET_STATE]});
    call(&mut local, 3, "events.subscribe", topics).await;
    pets.report("user".into(), PetEvent::Once("petted".into()));
    let seen = pet_state(&mut phone, "petted").await;
    assert_eq!(pet_state(&mut local, "petted").await, seen);

    // With a choice that omits it: nothing, although the pet changes.
    let topics = json!({"topics": [PET_STATE]});
    call(&mut local, 4, "events.unsubscribe", topics).await;
    let topics = json!({"topics": ["session.updated"]});
    call(&mut local, 5, "events.subscribe", topics).await;
    until(&mut notices, "petted").await;
    until(&mut notices, "idle").await;
    pets.report("user".into(), PetEvent::Once("petted".into()));
    pet_state(&mut phone, "petted").await;
    let waited = tokio::time::timeout(Duration::from_millis(300), local.next()).await;
    assert!(waited.is_err(), "unexpected message: {waited:?}");
}

/// The same choices on a connection limited to some methods, as a phone's is. Phones may not
/// subscribe today; this one may, to show that the choice alone decides.
#[tokio::test]
async fn a_restricted_connections_choice_decides_whether_it_gets_the_pet() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(&home, 5, "");
    let connected = || {
        let mut phone = Connection::restricted(Arc::clone(&daemon), vec!["events.subscribe"]);
        let hello =
            json!({"client": {"name": "test", "version": "0"}, "protocol": PROTOCOL_VERSION});
        send(&mut phone, "system.handshake", hello);
        phone
    };
    let state = Notification::new(PET_STATE, json!({}));
    assert!(connected().receives(&state), "default topics");
    for (topics, receives) in [
        (json!([PET_STATE]), true),
        (json!(["pet.*", "session.updated"]), true),
        (json!(["session.updated"]), false),
    ] {
        let mut phone = connected();
        send(&mut phone, "events.subscribe", json!({"topics": topics}));
        assert_eq!(phone.receives(&state), receives, "{topics}");
    }
}

fn send(connection: &mut Connection, method: &str, params: Value) {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let reply = connection.handle_text(&request.to_string()).response;
    let outcome = reply.expect("an immediate reply").outcome;
    assert!(matches!(outcome, Outcome::Result(_)), "{outcome:?}");
}

#[tokio::test]
async fn a_scheduled_approval_holds_the_pet_until_it_is_over() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(&home, 5, "");
    let mut notices = daemon.announcements();
    daemon.start_pets();
    until(&mut notices, "idle").await;

    // Answered, either way.
    for approve in [true, false] {
        let answer = daemon
            .approvals()
            .request(&daemon, "schedule", "secret".into());
        assert_eq!(next_animation(&mut notices).await, "waiting");
        assert!(
            daemon
                .approvals()
                .respond(daemon.approvals().list()[0].id, approve)
        );
        assert_eq!(answer.await, Ok(approve));
        assert_eq!(next_animation(&mut notices).await, "idle");
    }

    // Two at once: the pet waits for both.
    let _first = daemon
        .approvals()
        .request(&daemon, "schedule", "one".into());
    let (second, _answer) = daemon
        .approvals()
        .request_with_id(&daemon, "schedule", "two".into());
    assert_eq!(next_animation(&mut notices).await, "waiting");
    assert!(daemon.approvals().withdraw(&daemon, second, "too late"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(shown(&daemon), "waiting");
    let first = daemon.approvals().list()[0].id;
    assert!(daemon.approvals().respond(first, true));
    until(&mut notices, "idle").await;
}

/// A scheduled prompt's request is its session's: the session makes the pet wait, and the answer
/// on the card ends it.
#[tokio::test]
async fn the_answer_to_a_scheduled_sessions_request_releases_the_pet() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon(&home, 5, "");
    let mut notices = daemon.announcements();
    daemon.start_pets();
    until(&mut notices, "idle").await;

    let pets = daemon.pets().unwrap();
    pets.report("s/root".into(), PetEvent::Loop("waiting".into()));
    let (card, _answer) = daemon.approvals().request_for_session(
        &daemon,
        "tool",
        "s",
        imperium_protocol::session::ROOT_AGENT,
        "run_command".into(),
    );
    assert_eq!(next_animation(&mut notices).await, "waiting");
    assert!(daemon.approvals().respond(card, true));
    assert_eq!(next_animation(&mut notices).await, "working");
}

#[tokio::test]
async fn a_schedule_that_fires_wakes_the_pet_and_sets_it_working() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().display().to_string().replace('\\', "/");
    // Longer than `waking`, so the run is still going when it ends.
    let command = if cfg!(windows) {
        "ping -n 6 127.0.0.1"
    } else {
        "sleep 5"
    };
    let schedule = format!(
        r#"
        [[schedules]]
        id = "nightly"
        trigger = {{ every = "1s" }}
        action = {{ project = "{project}", command = "{command}" }}
        "#
    );
    // It sleeps as soon as nothing happens.
    let daemon = daemon(&home, 0, &schedule);
    let mut notices = daemon.announcements();
    daemon.start_pets();
    until(&mut notices, "waving").await;
    until(&mut notices, "sleeping").await;
    daemon.start_scheduler();
    assert_eq!(next_animation(&mut notices).await, "waking");
    assert_eq!(next_animation(&mut notices).await, "working");
}

fn shown(daemon: &DaemonState) -> String {
    daemon.pets().unwrap().state().unwrap().animation
}

/// `tick` as a whole module: one page of memory, exported with `tick`, whose body (locals and
/// instructions) is `body`.
fn module(body: &[u8]) -> Vec<u8> {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    // One type () -> (), one function of it, one memory of one page.
    bytes.extend([1, 4, 1, 0x60, 0, 0, 3, 2, 1, 0, 5, 4, 1, 1, 1, 1]);
    bytes.extend(*b"\x07\x11\x02\x06memory\x02\x00\x04tick\x00\x00");
    let size = u8::try_from(body.len()).unwrap();
    bytes.extend([10, size + 2, 1, size]);
    bytes.extend(body);
    bytes
}

/// Asks for `jumping` (2) in output word 16 (byte 64) on every tick.
const ASKS_TO_JUMP: &[u8] = &[0, 0x41, 0xc0, 0x00, 0x41, 0x02, 0x36, 0x02, 0x00, 0x0b];
/// `loop br 0 end`.
const NEVER_ENDS: &[u8] = &[0, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x0b];

/// A daemon whose selected pet is a package with `wasm` as its behaviour.
fn daemon_with_behaviour(home: &tempfile::TempDir, wasm: &[u8], setting: &str) -> Arc<DaemonState> {
    let bundled = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pets/pixel-clawd");
    let pet = home.path().join("packages/walker");
    std::fs::create_dir_all(pet.join("strips")).unwrap();
    for strip in ["idle", "jumping", "waving", "working"] {
        let name = format!("strips/{strip}.png");
        std::fs::copy(bundled.join(&name), pet.join(&name)).unwrap();
    }
    let manifest = json!({
        "id": "walker", "spriteVersionNumber": 3, "cell": {"width": 32, "height": 32},
        "imperium": {"behaviour": "walker.wasm"},
    });
    std::fs::write(pet.join("pet.json"), manifest.to_string()).unwrap();
    std::fs::write(pet.join("walker.wasm"), wasm).unwrap();
    let packages = home.path().join("packages").display().to_string();
    let config = format!(
        r#"
        [memory]
        enabled = false
        [pets]
        pet = "walker"
        folders = ["{}"]
        fidget = false
        {setting}
        "#,
        packages.replace('\\', "/")
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home.path()), settings, None)
}

#[tokio::test]
async fn a_pet_packages_behaviour_reaches_pet_state() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_with_behaviour(&home, &module(ASKS_TO_JUMP), "behaviours = true");
    let mut notices = daemon.announcements();
    daemon.start_pets();
    until(&mut notices, "waving").await;
    until(&mut notices, "jumping").await;
    assert_eq!(daemon.pets().unwrap().behaviour_problem(), None);
}

#[tokio::test]
async fn a_behaviour_that_never_ends_is_stopped_once_and_the_pet_goes_on() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_with_behaviour(&home, &module(NEVER_ENDS), "behaviours = true");
    let mut notices = daemon.announcements();
    daemon.start_pets();
    let problem = async {
        loop {
            let notice = notices.recv().await.unwrap();
            if notice.method == "pet.problem" {
                return notice.params;
            }
        }
    };
    let problem = tokio::time::timeout(Duration::from_secs(20), problem)
        .await
        .expect("a pet.problem within 20 s");
    assert_eq!(problem["pet_id"], "walker");
    assert!(
        problem["reason"].as_str().unwrap().contains("fuel"),
        "{problem}"
    );

    // Two more behaviour ticks would have passed: it is not run again.
    let again = tokio::time::timeout(Duration::from_millis(2_500), async {
        while notices.recv().await.unwrap().method != "pet.problem" {}
    });
    assert!(again.await.is_err(), "the behaviour ran again");
    let pets = daemon.pets().unwrap();
    pets.report("s/root".into(), PetEvent::Loop("working".into()));
    until(&mut notices, "working").await;
}

#[tokio::test]
async fn pet_behaviours_are_off_by_default_and_the_users_alone() {
    assert!(imperium_policy::settings::user_only("pets.behaviours"));
    let home = tempfile::tempdir().unwrap();
    // The same module as above, which would be stopped on its first tick.
    let daemon = daemon_with_behaviour(&home, &module(NEVER_ENDS), "");
    assert!(!daemon.settings().pets.behaviours);
    daemon.start_pets();
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(daemon.pets().unwrap().behaviour_problem(), None);
}
