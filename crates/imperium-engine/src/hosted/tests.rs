use imperium_api::{FunctionCall, ToolCall};
use imperium_models::Completion;

use super::*;
use crate::agent::test_proxied;

const SECRET: &str = "planted-secret-value";
/// What the daemon says the user keeps on this computer.
const KEPT: &str = "The archive in Ravenna opens with <the> \"blue\" key, ask Imke first.";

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

    fn kept(&self) -> Result<KeptSources, String> {
        Ok(KeptSources::default().environment("harbour", planted_file()))
    }
}

fn check() -> Check {
    Check::of(
        Planted.spans().unwrap(),
        Planted.kept().unwrap().index().unwrap(),
    )
}

/// A `Memory.md` with [`KEPT`] in it.
fn planted_file() -> PathBuf {
    static FOLDER: std::sync::LazyLock<tempfile::TempDir> = std::sync::LazyLock::new(|| {
        let folder = tempfile::tempdir().unwrap();
        let text =
            format!("## archive\n_The archive (project)_\n<!-- share: local-only -->\n\n{KEPT}\n");
        std::fs::write(folder.path().join("Memory.md"), text).unwrap();
        folder
    });
    FOLDER.path().join("Memory.md")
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
    let hosted = Hosted::with(Arc::new(Planted), Some(journal.clone()));
    let client = filtered(endpoint.clone(), "cloudy:big", Arc::new(hosted));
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
    let preview = preview_of(&messages, &check());
    assert!(preview.has_user_message);
    assert!(
        preview
            .lines
            .contains(&"Known secrets and credentials are masked in 2 places.".into())
    );
    assert!(!preview_of(&[], &check()).has_user_message);
}

/// What the stand-in endpoint is sent for `messages` in a session whose user typed `typed`, and
/// what the user is told.
async fn sent_for(messages: &[ChatMessage], typed: &[&str]) -> (String, Vec<String>) {
    let endpoint = Arc::new(Recording::default());
    let hosted = Hosted::with(Arc::new(Planted), None);
    for text in typed {
        hosted.typed(text);
    }
    let told = Arc::new(Mutex::new(Vec::new()));
    let notices = Arc::clone(&told);
    let _ = hosted.notices.set(Notices(Box::new(move |message: String| {
        notices.lock().unwrap().push(message);
    })));
    let client = filtered(endpoint.clone(), "cloudy:big", Arc::new(hosted));
    for _ in 0..2 {
        let request = ChatRequest {
            model: "big",
            messages,
            tools: &[],
            slot: None,
            max_tokens: None,
            effort: None,
        };
        client.stream(request, &mut |_| {}).await.unwrap();
    }
    let sent = endpoint.0.lock().unwrap().last().cloned().unwrap();
    let told = told.lock().unwrap().clone();
    (sent, told)
}

fn call(id: &str, name: &str, arguments: Value) -> ChatMessage {
    ChatMessage::Assistant {
        content: None,
        tool_calls: vec![ToolCall {
            id: id.into(),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: arguments.to_string(),
            },
        }],
    }
}

#[tokio::test]
async fn kept_memory_without_marks_is_left_out_and_the_user_is_told_once() {
    let messages = vec![
        ChatMessage::user(format!(
            "A summary.\n<conversation>\n{KEPT}\n</conversation>"
        )),
        call(
            "read",
            "read_file",
            serde_json::json!({"path": "Memory.md"}),
        ),
        result("read", format!("1\t## archive\n2\t{KEPT}\n3\tpublic line")),
        call(
            "write",
            "write_file",
            serde_json::json!({"path": "notes.md", "content": format!("x\n{KEPT}\ny")}),
        ),
        result("write", KEPT.replace('<', "\u{2039}").to_uppercase()),
    ];
    let (sent, told) = sent_for(&messages, &[]).await;
    for word in ["Ravenna", "RAVENNA", "Imke", "IMKE"] {
        assert!(!sent.contains(word), "{sent}");
    }
    for word in ["A summary.", "public line", "notes.md"] {
        assert!(sent.contains(word), "{sent}");
    }
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("cloudy:big"), "{told:?}");
    assert!(
        told[0].ends_with(": archive"),
        "the memory is named: {told:?}"
    );
    assert!(!told[0].contains("Ravenna"), "{told:?}");
    let shared = text_for_others(&format!("> {}\nnext", told[0]));
    assert!(!shared.contains("archive"), "not to others: {shared}");
    assert!(
        shared.ends_with("(private or local-only)\nnext"),
        "{shared}"
    );
    // The call's arguments are still JSON.
    let sent: Vec<ChatMessage> = serde_json::from_str(&sent).unwrap();
    let ChatMessage::Assistant { tool_calls, .. } = &sent[3] else {
        panic!("{sent:?}");
    };
    let arguments: Value = serde_json::from_str(sent_arguments(&tool_calls[0])).unwrap();
    assert!(arguments["content"].as_str().unwrap().starts_with("x\n["));
}

#[tokio::test]
async fn what_the_user_typed_is_sent() {
    let messages = vec![ChatMessage::user(format!("Remember: {KEPT}"))];
    let (sent, told) = sent_for(&messages, &[&format!("Remember: {KEPT}")]).await;
    assert!(sent.contains("Ravenna"), "{sent}");
    assert!(told.is_empty(), "{told:?}");
    let (sent, _) = sent_for(&messages, &["Remember it"]).await;
    assert!(!sent.contains("Ravenna"), "{sent}");
}

#[tokio::test]
async fn an_old_program_that_read_memory_is_judged_by_its_call() {
    let messages = vec![
        call(
            "named",
            "run_script",
            serde_json::json!({"code": "print(memory_read(name='x'))"}),
        ),
        result(
            "named",
            "FIRST-SECRET\n(1 tool call: memory_read ×1)".into(),
        ),
        call(
            "built",
            "run_script",
            serde_json::json!({"code": "tool(n)"}),
        ),
        result(
            "built",
            "SECOND-SECRET\n(1 tool call: memory_read ×1)".into(),
        ),
        call(
            "other",
            "run_script",
            serde_json::json!({"code": "print(1)"}),
        ),
        result("other", "one\n(no tool calls)".into()),
    ];
    let (sent, _) = sent_for(&messages, &[]).await;
    assert!(!sent.contains("-SECRET"), "{sent}");
    assert!(sent.contains("(no tool calls)"), "{sent}");
}

#[test]
fn a_program_that_read_kept_memory_prints_for_this_computer_only() {
    let output = format!("LOUD {}", withhold("part"));
    let kept = script_result("print(x)", output, true);
    assert_eq!(strip(&kept), "");
    assert!(kept.contains("LOUD part"), "a local model reads it: {kept}");
    assert_eq!(script_result("print(1)", "1".into(), false), "1");
    let public = script_result("memory_read()", "public".into(), false);
    assert_eq!(settled("run_script", "memory_read()", &public), "public");
}

/// Whatever rewrites a conversation sees it without the parts that stay here.
#[test]
fn a_settled_conversation_holds_nothing_that_stays_here() {
    let settled = settled_messages(&conversation());
    let text = serde_json::to_string(&settled).unwrap();
    for hidden in [
        "OLD-INDEX",
        "OLD-BLOCK",
        "OLD-RESULT",
        "WRAPPED-RESULT",
        "LOCAL-ONLY-TEXT",
    ] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    assert!(text.contains("public "), "{text}");
    assert_eq!(settled.len(), conversation().len());
}

#[test]
fn a_harness_that_can_reach_a_hosted_model_is_told_what_it_was_not_given() {
    let given = for_open_harness(mark(format!("public {}", withhold("LOCAL-ONLY-TEXT"))));
    assert!(!given.contains("LOCAL-ONLY-TEXT"), "{given}");
    assert!(given.contains("public"), "{given}");
    assert!(given.contains(KEPT_FROM_HARNESS), "{given}");
    assert_eq!(for_open_harness("plain".into()), "plain");
}

/// The conversation is saved as a turn ends, so until then only the journal tells that there is
/// something to ask about.
#[test]
fn the_preview_knows_a_message_whose_turn_is_not_saved_yet() {
    let folder = tempfile::tempdir().unwrap();
    let journal = folder.path().join("s.jsonl");
    assert!(!switch_preview(&journal, &Planted).unwrap().has_user_message);
    let event = imperium_protocol::session::AgentEvent {
        agent_id: ROOT_AGENT.into(),
        event: SessionEvent::TurnStarted {
            text: "hello".into(),
            attachments: Vec::new(),
        },
    };
    let line = serde_json::to_string(&event).unwrap();
    std::fs::write(&journal, format!("{line}\n")).unwrap();
    let preview = switch_preview(&journal, &Planted).unwrap();
    assert!(preview.has_user_message);
    assert!(
        preview
            .lines
            .iter()
            .any(|line| line.contains("not saved yet"))
    );
}

#[test]
fn the_index_is_kept_until_a_file_changes() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("Memory.md");
    let write = |mark: &str| {
        let text = format!("## a\n_A (project)_\n{mark}\n\n{KEPT}\n");
        std::fs::write(&file, text).unwrap();
    };
    let sources = KeptSources::default().environment("e", file.clone());
    assert!(sources.index().unwrap().is_empty(), "no file, no memory");
    write("<!-- share: default -->");
    assert!(sources.index().unwrap().is_empty());
    write("<!-- share: local-only -->");
    let first = sources.index().unwrap();
    assert!(!first.is_empty(), "the mark holds from the next request on");
    assert!(
        Arc::ptr_eq(&first, &sources.index().unwrap()),
        "not read again"
    );
    std::fs::remove_file(&file).unwrap();
    assert!(sources.index().unwrap().is_empty());
}

/// An entry an editor holds is not taken for one that is not there: its text would be sent, and
/// would go on being sent for as long as no file changes.
#[cfg(windows)]
#[test]
fn a_global_memory_that_cannot_be_read_refuses_the_request_until_it_can() {
    use std::os::windows::fs::OpenOptionsExt;
    // Keeps others from reading the file until it is dropped.
    let hold = |file: &Path| {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).share_mode(0).open(file).unwrap()
    };
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("memory").join("global");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("archive.md");
    let text = format!(
        "---\nname: archive\ndescription: The archive\ntype: project\nshare: local-only\n---\n\n\
         {KEPT}\n"
    );
    std::fs::write(&file, &text).unwrap();
    // Neither is an entry, and neither stands in the way.
    std::fs::write(dir.join("notes.md"), "no front matter").unwrap();
    std::fs::create_dir(dir.join("folder.md")).unwrap();
    let sources = KeptSources::default().store(imperium_memory::Store::new(data.path()));

    let held = hold(&file);
    let error = sources.index().unwrap_err();
    assert!(error.contains("archive.md"), "{error}");
    drop(held);
    assert!(!sources.index().unwrap().is_empty(), "read once it can be");

    // A passing lock only delays the request.
    std::fs::write(&file, format!("{text}More.\n")).unwrap();
    let held = hold(&file);
    let passing = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        drop(held);
    });
    assert!(!sources.index().unwrap().is_empty());
    passing.join().unwrap();
}

/// Run by hand, optimised: `cargo test --release -p imperium-engine --lib measure_ -- --ignored
/// --nocapture`.
#[test]
#[ignore = "a measurement"]
fn measure_the_last_check_on_a_long_request() {
    let median = |mut run: Box<dyn FnMut() + '_>| {
        let mut times: Vec<_> = (0..7)
            .map(|_| {
                let begun = std::time::Instant::now();
                run();
                begun.elapsed()
            })
            .collect();
        times.sort();
        times[3]
    };
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("memory").join("global");
    std::fs::create_dir_all(&dir).unwrap();
    for n in 0..2_000 {
        let body: String = (0..60)
            .map(|w| format!("word{} ", (n * 61 + w * 7) % 9_973))
            .collect();
        std::fs::write(
            dir.join(format!("e{n}.md")),
            format!("---\nname: e{n}\ndescription: Entry {n}\ntype: project\nshare: local-only\n---\n\n{body}\n"),
        )
        .unwrap();
    }
    let store = || imperium_memory::Store::new(data.path());
    let sources = || KeptSources::default().store(store());
    let text: String = (0..160_000).map(|n| format!("t{} ", n % 99_991)).collect();
    let messages = vec![ChatMessage::user(
        text[..1_000_000.min(text.len())].to_owned(),
    )];
    let begun = std::time::Instant::now();
    let index = sources().index().unwrap();
    let first = begun.elapsed();
    assert!(!index.is_empty());
    let known = median(Box::new(|| drop(sources().index().unwrap())));
    let none = Check::of(Arc::new(|_: &str| Vec::new()), Arc::default());
    let without = median(Box::new(|| drop(hosted_messages(&messages, &none))));
    let check = Check::of(Arc::new(|_: &str| Vec::new()), index);
    let with = median(Box::new(|| drop(hosted_messages(&messages, &check))));
    println!(
        "index read: {first:?}; looked at again: {known:?}; {} characters without the check: \
         {without:?}, with it: {with:?}",
        text.len().min(1_000_000)
    );
}
