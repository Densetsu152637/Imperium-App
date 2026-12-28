//! The client against a scripted server on an in-memory stream.

use std::path::PathBuf;

use imperium_lsp::{Client, Event, read_message, to_uri, write_message};
use serde_json::{Value, json};
use tokio::io::{BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc::UnboundedReceiver;

struct Fake {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
    root: PathBuf,
}

impl Fake {
    async fn next(&mut self) -> Value {
        read_message(&mut self.reader).await.unwrap()
    }
    async fn send(&mut self, message: Value) {
        write_message(&mut self.writer, &message).await.unwrap();
    }
    async fn ask(&mut self, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": "s1", "method": method, "params": params}))
            .await;
        self.next().await
    }
}

async fn start(sync: u8) -> (Client, UnboundedReceiver<Event>, Fake) {
    let root = std::env::temp_dir();
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (read, write) = tokio::io::split(ours);
    let (client, events) = Client::over_stream(read, write, &root);
    let (read, writer) = tokio::io::split(theirs);
    let mut fake = Fake {
        reader: BufReader::new(read),
        writer,
        root,
    };
    let starting = client.clone();
    let initialized = tokio::spawn(async move { starting.initialize().await });
    let first = fake.next().await;
    assert_eq!(first["method"], "initialize");
    // Present, as the protocol asks, and no id a sandboxed server would look for in vain.
    assert_eq!(first["params"].get("processId"), Some(&Value::Null));
    assert_eq!(
        first["params"]["workspaceFolders"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    fake.send(json!({"jsonrpc": "2.0", "id": first["id"],
        "result": {"capabilities": {"textDocumentSync": sync}}}))
        .await;
    assert_eq!(fake.next().await["method"], "initialized");
    initialized.await.unwrap().unwrap();
    (client, events, fake)
}

#[tokio::test]
async fn changes_follow_the_servers_sync_kind_and_tabs_share_versions() {
    for (kind, ranged) in [(2, true), (1, false)] {
        let (client, _events, mut fake) = start(kind).await;
        let file = fake.root.join("a.rs");
        client.open(&file, "rust", "ab\ncd\n");
        assert_eq!(fake.next().await["method"], "textDocument/didOpen");
        client.open(&file, "rust", "ab\ncXd\n");
        let change = fake.next().await;
        assert_eq!(change["params"]["textDocument"]["version"], 2);
        assert_eq!(
            change["params"]["contentChanges"][0]["range"].is_object(),
            ranged
        );
        client.focus(&file);
        let resent = fake.next().await;
        assert_eq!(resent["params"]["textDocument"]["version"], 3);
        assert_eq!(resent["params"]["contentChanges"][0]["text"], "ab\ncXd\n");
    }
}

#[tokio::test]
async fn server_requests_apply_nothing_and_stay_inside_the_folder() {
    let (_client, mut events, mut fake) = start(1).await;
    let answer = fake.ask("workspace/applyEdit", json!({"edit": {}})).await;
    assert_eq!(answer["result"]["applied"], false);
    assert!(matches!(events.recv().await, Some(Event::ApplyEdit(_))));
    for uri in ["https://example.com/", "file:///etc/passwd"] {
        let answer = fake.ask("window/showDocument", json!({"uri": uri})).await;
        assert_eq!(answer["result"]["success"], false);
    }
    let answer = fake.ask("workspace/execute", json!({})).await;
    assert_eq!(answer["error"]["code"], -32601);
    let answer = fake
        .ask(
            "client/registerCapability",
            json!({"registrations": [{"id": "w",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": {"watchers": [{"globPattern": "/etc/**"}]}}]}),
        )
        .await;
    assert!(answer["error"].is_object());
}

#[tokio::test]
async fn diagnostics_are_bounded_and_filtered() {
    let (client, mut events, mut fake) = start(1).await;
    let file = fake.root.join("a.rs");
    client.open(&file, "rust", "x");
    client.change(&file, "xy");
    let publish = |uri: String, version: i64, count: usize| {
        let item = json!({"range": {"start": {"line": 0, "character": 0},
            "end": {"line": 0, "character": 1}}, "message": "m"});
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "version": version, "diagnostics": vec![item; count]}})
    };
    fake.send(publish("file:///nowhere/b.rs".into(), 1, 1))
        .await;
    fake.send(publish(to_uri(&file), 9, 1)).await;
    fake.send(publish(to_uri(&file), 1, 2000)).await;
    let Some(Event::Diagnostics {
        stale,
        diagnostics,
        dropped,
        ..
    }) = events.recv().await
    else {
        panic!("no diagnostics");
    };
    assert!(stale);
    assert_eq!(diagnostics.len(), 1000);
    assert_eq!(dropped, 1);
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_request_is_cancelled() {
    let (client, _events, mut fake) = start(1).await;
    let waiting =
        tokio::spawn(async move { client.request("textDocument/hover", json!({})).await });
    assert_eq!(fake.next().await["method"], "textDocument/hover");
    assert_eq!(fake.next().await["method"], "$/cancelRequest");
    assert!(waiting.await.unwrap().is_err());
}

#[tokio::test]
async fn an_oversized_message_ends_the_connection() {
    use tokio::io::AsyncWriteExt;
    let (_client, mut events, mut fake) = start(1).await;
    fake.writer
        .write_all(b"Content-Length: 20971520\r\n\r\n")
        .await
        .unwrap();
    assert!(matches!(events.recv().await, Some(Event::Closed(_))));
}

#[tokio::test]
async fn a_held_initialize_lets_the_server_load_nothing_until_it_is_told() {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(ours);
    let (client, _events) = Client::over_stream(read, write, &std::env::temp_dir());
    let (mut reader, mut writer) = {
        let (read, writer) = tokio::io::split(theirs);
        (BufReader::new(read), writer)
    };
    let starting = client.clone();
    let hello = tokio::spawn(async move { starting.initialize_held(Value::Null).await });
    let first = read_message(&mut reader).await.unwrap();
    let answer = json!({"jsonrpc": "2.0", "id": first["id"], "result": {"capabilities": {}}});
    write_message(&mut writer, &answer).await.unwrap();
    hello.await.unwrap().unwrap();
    // The next message is what the caller sends, not `initialized`.
    let file = std::env::temp_dir().join("held.rs");
    client.open(&file, "rust", "x");
    let next = read_message(&mut reader).await.unwrap();
    assert_eq!(next["method"], "textDocument/didOpen");
    client.initialized();
    let next = read_message(&mut reader).await.unwrap();
    assert_eq!(next["method"], "initialized");
}
