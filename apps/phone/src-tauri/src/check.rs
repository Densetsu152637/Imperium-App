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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures_util::future::BoxFuture;
    use imperium_phone_link::{LinkError, Paired, Transport};

    use super::*;
    use crate::computers::Computer;
    use crate::notify::NotifySettings;
    use crate::pairing::PairRequest;

    /// A check that must not dial anything.
    struct NoDialer;

    impl Dialer for NoDialer {
        fn transport(&self, _: &Computer) -> Result<Arc<dyn Transport>, LinkError> {
            panic!("the check dialled a computer");
        }

        fn pair<'a>(
            &'a self,
            _: &'a PairRequest,
            _: &'a str,
        ) -> BoxFuture<'a, Result<Paired, LinkError>> {
            panic!("the check paired");
        }
    }

    #[test]
    fn a_check_with_a_switch_off_or_nothing_paired_connects_to_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(run_blocking(&NoDialer, dir.path(), "{}"), "[]");

        let mut store = ComputerStore::open(dir.path()).unwrap();
        let computer = store.record_for("pc", "wss://pc/rpc", "pin");
        store.save(computer).unwrap();
        Notifier::new(dir.path())
            .set_settings(NotifySettings {
                notifications: true,
                background: false,
            })
            .unwrap();
        assert_eq!(run_blocking(&NoDialer, dir.path(), "{}"), "[]");
    }
}
