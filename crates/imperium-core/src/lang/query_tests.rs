//! The server backend against a fake server on an in-memory stream.

use imperium_lsp::{read_message, write_message};
use imperium_tools::codeq::Lang;
use std::path::Path;
use tokio::io::{BufReader, DuplexStream, ReadHalf, WriteHalf};

use super::*;

struct Fake {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
}

impl Fake {
    async fn next(&mut self) -> Value {
        read_message(&mut self.reader).await.unwrap()
    }

    async fn send(&mut self, message: Value) {
        write_message(&mut self.writer, &message).await.unwrap();
    }

    /// Answers the next request, skipping notifications; returns its method.
    async fn answer(&mut self, result: Value) -> String {
        loop {
            let message = self.next().await;
            if message["id"].is_null() {
                continue;
            }
            self.send(json!({"jsonrpc": "2.0", "id": message["id"], "result": result}))
                .await;
            return message["method"].as_str().unwrap().to_owned();
        }
    }
}

async fn server(root: &Path, capabilities: Value) -> (Client, Fake) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(ours);
    let (client, _events) = Client::over_stream(read, write, root);
    let (read, writer) = tokio::io::split(theirs);
    let mut fake = Fake {
        reader: BufReader::new(read),
        writer,
    };
    let (started, _) = tokio::join!(
        client.initialize(),
        fake.answer(json!({"capabilities": capabilities}))
    );
    started.unwrap();
    (client, fake)
}

fn project() -> (tempfile::TempDir, Vec<Site>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.rs");
    std::fs::write(&path, "fn f() {}\nfn g() { f() }\n").unwrap();
    let at = Point { line: 0, column: 3 };
    let label = String::new();
    (dir, vec![Site { path, at, label }])
}

fn request(query: Query, definitions: &[Site]) -> CodeRequest<'_> {
    CodeRequest {
        query,
        lang: Lang::Rust,
        symbol: "f",
        definitions,
    }
}

#[tokio::test]
async fn callers_come_from_the_call_hierarchy() {
    let (dir, definitions) = project();
    let (client, mut fake) = server(dir.path(), json!({"callHierarchyProvider": true})).await;
    let uri = to_uri(&definitions[0].path);
    let range = json!({"start": {"line": 1, "character": 9}});
    let request = request(Query::Callers, &definitions);
    let (sites, ()) = tokio::join!(ask(&client, "rust", &request), async {
        fake.answer(json!([{"name": "f", "uri": uri}])).await;
        fake.answer(json!([{
            "from": {"name": "g\n", "uri": uri, "selectionRange": range},
            "fromRanges": [range]
        }]))
        .await;
    });
    let sites = sites.unwrap();
    assert_eq!(sites.len(), 1);
    assert_eq!((sites[0].at.line, sites[0].label.as_str()), (1, "in g"));
}

#[tokio::test]
async fn a_missing_capability_or_indexing_is_never_proven() {
    let (dir, definitions) = project();
    let (client, mut fake) = server(dir.path(), json!({"definitionProvider": true})).await;
    let references = request(Query::References, &definitions);
    assert_eq!(
        ask(&client, "rust", &references).await,
        Err("the server cannot answer this query")
    );
    fake.send(json!({"jsonrpc": "2.0", "method": "$/progress",
        "params": {"token": "index", "value": {"kind": "begin"}}}))
        .await;
    while !client.busy() {
        tokio::task::yield_now().await;
    }
    let definition = request(Query::Definition, &definitions);
    assert_eq!(
        ask(&client, "rust", &definition).await,
        Err("still indexing")
    );
}

#[tokio::test]
async fn a_server_error_or_foreign_location_falls_back() {
    let (dir, definitions) = project();
    let (client, mut fake) = server(dir.path(), json!({"referencesProvider": true})).await;
    let request = request(Query::References, &definitions);
    let (sites, _) = tokio::join!(
        ask(&client, "rust", &request),
        fake.answer(json!([{"uri": "jdt://nowhere", "range": {}}]))
    );
    assert!(sites.is_err());
}
