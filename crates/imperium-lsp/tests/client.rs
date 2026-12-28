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
    // Without it a server may offer commands only, or nothing.
    let actions = &first["params"]["capabilities"]["textDocument"]["codeAction"];
    assert!(actions["codeActionLiteralSupport"]["codeActionKind"]["valueSet"].is_array());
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
        "result": {"capabilities": {"textDocumentSync": sync,
            "codeActionProvider": {"resolveProvider": true}}}}))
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

/// A server finds a quick fix by the problem it is told of, so each one in the range goes back as
/// the server sent it, `data` included, until the text changes.
#[tokio::test]
async fn a_request_for_quick_fixes_names_the_servers_own_problems_there() {
    let (client, mut events, mut fake) = start(1).await;
    let file = fake.root.join("a.ts");
    client.open(
        &file,
        "typescript",
        "consle.log(1);\nconst a: number = 'b';\n",
    );
    fake.next().await;
    let problem = |line: u64, from: u64, to: u64, code: u64| {
        json!({"range": {"start": {"line": line, "character": from},
            "end": {"line": line, "character": to}}, "message": "m", "severity": 1,
            "code": code, "source": "typescript", "data": {"fix": code}})
    };
    let (name, kind) = (problem(0, 0, 6, 2552), problem(1, 6, 7, 2322));
    fake.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
        "params": {"uri": to_uri(&file), "version": 1, "diagnostics": [name, kind]}}),
    )
    .await;
    events.recv().await.unwrap();
    // The focus sends the same text as a new version: what is known of it still holds.
    client.focus(&file);
    fake.next().await;
    for (start, end, expected) in [
        ((0, 0), (0, 0), json!([name])),
        ((0, 6), (0, 6), json!([name])),
        ((0, 7), (1, 0), json!([])),
        ((0, 0), (2, 0), json!([name, kind])),
    ] {
        let (asking, path) = (client.clone(), file.clone());
        let asked = tokio::spawn(async move { asking.code_actions(&path, start, end).await });
        let request = fake.next().await;
        assert_eq!(request["method"], "textDocument/codeAction");
        assert_eq!(request["params"]["context"]["diagnostics"], expected);
        fake.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": []}))
            .await;
        asked.await.unwrap().unwrap();
    }
    // Places in an older text are not sent.
    client.change(&file, "\nconsle.log(1);\n");
    fake.next().await;
    let asking = client.clone();
    tokio::spawn(async move { asking.code_actions(&file, (0, 0), (2, 0)).await });
    let request = fake.next().await;
    assert_eq!(request["params"]["context"]["diagnostics"], json!([]));
}

#[tokio::test]
async fn an_action_without_its_edit_is_resolved_where_the_server_can() {
    let (client, _events, mut fake) = start(1).await;
    let whole = json!({"title": "a", "edit": {"changes": {}}});
    assert_eq!(client.resolved(whole.clone()).await.unwrap(), whole);
    let (asking, part) = (client.clone(), json!({"title": "b", "data": 1}));
    let asked = tokio::spawn(async move { asking.resolved(part).await });
    let request = fake.next().await;
    assert_eq!(request["method"], "codeAction/resolve");
    assert_eq!(request["params"]["data"], 1);
    fake.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": whole}))
        .await;
    assert_eq!(asked.await.unwrap().unwrap(), whole);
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
