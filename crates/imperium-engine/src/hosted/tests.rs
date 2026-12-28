use imperium_api::{FunctionCall, ToolCall};
use imperium_models::Completion;

use super::*;
use crate::agent::test_proxied;

const SECRET: &str = "planted-secret-value";

#[derive(Debug)]
struct Planted;

impl HostedSecrets for Planted {
    fn spans(&self) -> Result<SecretSpans, String> {
        Ok(Arc::new(|text: &str| {
            text.match_indices(SECRET)
                .map(|(at, value)| at..at + value.len())
                .collect()
        }))
    }
}

/// Keeps every request it is sent.
#[derive(Debug, Default)]
struct Recording(Mutex<Vec<String>>);

impl ChatClient for Recording {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        _: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        let body = serde_json::to_string(request.messages).unwrap();
        self.0.lock().unwrap().push(body);
        Box::pin(async { Ok(Completion::default()) })
    }
}

fn memory_call(id: &str) -> ChatMessage {
    ChatMessage::Assistant {
        content: None,
        tool_calls: vec![ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: "memory_read".into(),
                arguments: "{}".into(),
            },
        }],
    }
}

fn result(id: &str, content: String) -> ChatMessage {
    ChatMessage::Tool {
        tool_call_id: id.into(),
        content,
    }
}

fn conversation() -> Vec<ChatMessage> {
    vec![
        ChatMessage::System {
            content: format!(
                "Rules.\n{INDEX_HEADER}- old (global, user): OLD-INDEX\n\n\
                 {BLOCK_OPEN}\nOLD-BLOCK\n{BLOCK_CLOSE}"
            ),
        },
        ChatMessage::User {
            content: format!("key {SECRET}"),
            images: Vec::new(),
        },
        memory_call("old"),
        result("old", "OLD-RESULT".into()),
        ChatMessage::Assistant {
            content: None,
            tool_calls: vec![test_proxied("wrapped", "memory_read", Value::Null)],
        },
        result("wrapped", "WRAPPED-RESULT".into()),
        memory_call("new"),
        result(
            "new",
            mark(format!("public {}", withhold("LOCAL-ONLY-TEXT"))),
        ),
    ]
}

#[tokio::test]
async fn a_hosted_endpoint_gets_no_secret_and_no_local_memory_and_the_record_matches() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("s.jsonl");
    std::fs::write(&journal, "{}\n{}\n").unwrap();
    let endpoint = Arc::new(Recording::default());
    let client = hosted_client(
        endpoint.clone(),
        "cloudy:big",
        Arc::new(Planted),
        Some(journal.clone()),
    );
    let messages = conversation();
    let before = serde_json::to_string(&messages).unwrap();
    for _ in 0..2 {
        let request = ChatRequest {
            model: "big",
            messages: &messages,
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        };
        client.stream(request, &mut |_| {}).await.unwrap();
    }
    let sent = endpoint.0.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1], "the same text is masked the same way");
    for hidden in [
        SECRET,
        "OLD-INDEX",
        "OLD-BLOCK",
        "OLD-RESULT",
        "WRAPPED-RESULT",
        "LOCAL-ONLY-TEXT",
    ] {
        assert!(!sent[0].contains(hidden), "{hidden} was sent");
    }
    assert!(sent[0].contains("public "));
    assert_eq!(serde_json::to_string(&messages).unwrap(), before);

    let records = sent_records(&journal);
    assert_eq!(records.len(), 1);
    assert_eq!(
        (records[0].provider.as_str(), records[0].model.as_str()),
        ("cloudy", "big")
    );
    assert_eq!((records[0].from_seq, records[0].to_seq), (0, 2));
    // It is on disk, so a restart keeps it, and a branch takes it.
    let branch = dir.path().join("b.jsonl");
    inherit_sent(&journal, &branch).unwrap();
    assert_eq!(sent_records(&branch), records);
}

#[test]
fn local_only_sections_are_wrapped_and_cut_results_are_dropped() {
    let file = "# Notes\n\n## open\n_Open (project)_\n\nfine\n\n## db\n_Db (project)_\n\
                <!-- share: local-only -->\n\nSECRET-HOST\n";
    let shown = imperium_memory::environment::for_reading(file);
    let wrapped = withhold_sections(&shown, file);
    assert!(!strip(&wrapped).contains("SECRET-HOST"));
    assert!(strip(&wrapped).contains("fine"));
    assert_eq!(strip(&format!("tail {CLOSE}")), LEFT_OUT);
    assert!(!protect(MARKED).contains(MARKED));
}

#[test]
fn times_are_written_in_utc() {
    assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc(1_709_210_096), "2024-02-29T12:34:56Z");
}

#[test]
fn the_preview_counts_what_the_filter_masks() {
    let messages = vec![ChatMessage::User {
        content: format!("{SECRET} and {SECRET}"),
        images: Vec::new(),
    }];
    let preview = preview_of(&messages, &*Planted.spans().unwrap());
    assert!(preview.has_user_message);
    assert!(
        preview
            .lines
            .contains(&"Known secrets and credentials are masked in 2 places.".into())
    );
    assert!(!preview_of(&[], &*Planted.spans().unwrap()).has_user_message);
}
