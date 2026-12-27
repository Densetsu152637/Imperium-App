//! What the background check does, apart from the JNI: see `background`.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use imperium_phone_link::{Connection, Token};
use imperium_protocol::methods::Peer;
use serde_json::json;
use tokio::time::timeout;

use crate::bridge::Dialer;
use crate::computers::ComputerStore;
use crate::notify::{Note, Notifier};

/// The longest one computer may take; the job has a few minutes in all.
const LIMIT: Duration = Duration::from_secs(30);

/// `tokens` is a JSON object from computer id to device token, decrypted by the job. The result is
/// the JSON list of notes to post. Errors give an empty list: nothing about them is logged, so no
/// token can reach a log.
pub fn run_blocking(dialer: &dyn Dialer, dir: &Path, tokens: &str) -> String {
    let notes = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map(|runtime| runtime.block_on(run(dialer, dir, tokens)))
        .unwrap_or_default();
    serde_json::to_string(&notes).unwrap_or_else(|_| "[]".to_string())
}

async fn run(dialer: &dyn Dialer, dir: &Path, tokens: &str) -> Vec<Note> {
    let notifier = Notifier::new(dir);
    let Ok(store) = ComputerStore::open(dir) else {
        return Vec::new();
    };
    if !notifier.wants_background(store.all().len()) {
        return Vec::new();
    }
    let mut tokens: HashMap<String, String> = serde_json::from_str(tokens).unwrap_or_default();
    let mut notes = Vec::new();
    for computer in store.all() {
        let (Some(token), Ok(transport)) =
            (tokens.remove(&computer.id), dialer.transport(computer))
        else {
            continue;
        };
        let token = Token::new(token);
        let listed = timeout(LIMIT, async {
            let client = Peer {
                name: "imperium-phone".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            };
            let mut connection = Connection::open(&*transport, &token, client).await?;
            connection.call_value("approvals.list", json!({})).await
        })
        .await;
        if let Ok(Ok(listed)) = listed
            && let Some(approvals) = listed["approvals"].as_array()
        {
            notes.extend(notifier.approvals(&computer.id, &computer.name, approvals));
        }
    }
    notes
}
