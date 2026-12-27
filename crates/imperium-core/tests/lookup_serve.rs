//! `imperium-core lookup-serve` spoken to by the daemon's own MCP client.

use std::process::Stdio;
use std::time::Duration;

use imperium_lookup::fixtures;
use imperium_mcp::{Client, PROTOCOL_VERSION};
use serde_json::{Value, json};

#[tokio::test]
async fn the_daemons_client_lists_reads_and_calls_the_lookup_server() {
    let dir = tempfile::tempdir().unwrap();
    let pack = fixtures::dictionary(dir.path()).unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_imperium-core"))
        .arg("lookup-serve")
        .arg("--pack")
        .arg(&pack)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let client = Client::over_stream(
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        Duration::from_secs(30),
    );
    client
        .request(
            "initialize",
            json!({"protocolVersion": PROTOCOL_VERSION, "capabilities": {},
                   "clientInfo": {"name": "test", "version": "0"}}),
        )
        .await
        .unwrap();
    client
        .notify("notifications/initialized", json!({}))
        .await
        .unwrap();

    let tools = client.request("tools/list", json!({})).await.unwrap();
    assert_eq!(tools["tools"][0]["name"], "lookup");
    let described = tools["tools"][0]["description"].as_str().unwrap();
    assert!(
        described.contains("Installed packs: fixture-dict@"),
        "{described}"
    );

    let resources = client.request("resources/list", json!({})).await.unwrap();
    assert_eq!(resources["resources"][0]["uri"], "imperium-lookup://packs");
    let read = client
        .request("resources/read", json!({"uri": "imperium-lookup://packs"}))
        .await
        .unwrap();
    assert!(
        read["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("fixture-dict")
    );

    // The hostile fixture entry comes out stripped.
    let result = client
        .request(
            "tools/call",
            json!({"name": "lookup", "arguments": {"query": "inject"}}),
        )
        .await
        .unwrap();
    let structured = &result["structuredContent"];
    for field in ["passages", "meta", "attribution"] {
        assert!(
            structured[field].as_array().is_some_and(|a| !a.is_empty()),
            "{field}: {structured}"
        );
    }
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Attribution:"), "{text}");
    assert!(
        !text.contains([
            '\u{202E}',
            '\u{200B}',
            '\u{E0041}',
            '\u{0007}',
            '\u{2066}',
            '\u{FEFF}'
        ]),
        "{text:?}"
    );
    assert_eq!(result["isError"], Value::Bool(false));
}
