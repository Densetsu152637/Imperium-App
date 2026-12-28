//! A part of a Ratio program that is stricter than the session asks before a call. The permission
//! request that clients receive then shows what the call does, as one outside Ratio, with the whole
//! of a file change, and the answer to it is for that call alone.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, Program, compile};
use imperium_engine::{LoopGuardConfig, Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::permissions::PermissionRule;
use imperium_protocol::session::{PermissionDecision, PermissionOption, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// Added to a question that a part of the program asked.
const FRAME: &str = " (the harness's frame asks before it runs)";

type Calls = Vec<(&'static str, Value)>;

/// One permission request as a client receives it.
#[derive(Debug)]
struct Request {
    tool: String,
    summary: String,
    options: Vec<PermissionOption>,
    suggested_rule: Option<PermissionRule>,
    suggested_rules: Vec<PermissionRule>,
}

/// What a turn asked, and the text of `a.txt` after it.
#[derive(Debug)]
struct Seen {
    asked: Vec<Request>,
    written: Option<String>,
}

/// A program whose turn makes `calls` in a child frame with the fields `frame`.
fn program(calls: &[(&str, Value)], frame: &str) -> Program {
    let mut body = String::new();
    for (n, (tool, arguments)) in calls.iter().enumerate() {
        let fields: Vec<String> = arguments
            .as_object()
            .expect("an object")
            .iter()
            .map(|(k, v)| format!("{k}: {:?}", v.as_str().expect("a text value")))
            .collect();
        body.push_str(&format!(
            r#"  let r{n} = result(|| tools.call_tool("{tool}", json.encode({{ {} }})))
  let said{n} = match r{n} {{
    Ok {{ value }} => "ok {{value.text}}",
    Err {{ error }} => "err {{text.show(error)}}",
  }}
"#,
            fields.join(", ")
        ));
    }
    let said: Vec<String> = (0..calls.len()).map(|n| format!("{{said{n}}}")).collect();
    let source = format!(
        r#"meta {{ name: "question_probe", version: "0.1.0", description: "Test probe: calls in a stricter frame" }}

harness framed() -> Untrusted<Str>
  with {{ {frame} }}
{{
{body}  "{}"
}}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  {{ text: framed(), status: ReplyStatus.done }}
}}
"#,
        said.join("; ")
    );
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(
        Source::User,
        ratio::PackageName::parse("question_probe").expect("a package name"),
    );
    let file = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, file.clone());
    registry.add_file(&package, file, source.as_bytes().to_vec());
    match compile(&registry, "user:question_probe") {
        Ok(program) => program,
        Err(e) => panic!("the probe does not compile: {e:?}\n{source}"),
    }
}

fn harness(program: Program) -> Arc<Harness> {
    Arc::new(Harness {
        program,
        source: "user".into(),
        aliases: [("princeps".to_owned(), None)].into(),
        settings: Default::default(),
        headless: false,
        cost_cap: None,
        token_cap: None,
        card: Card {
            max_output: Some(4000),
            window: Some(32_768),
            prices: None,
            local: false,
            structured: ratio::host::Structured::None,
            logprobs: false,
            thinking_cap: false,
            reasoning_stream: false,
        },
        watch: None,
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    })
}

/// A model that makes `calls` one at a time, then answers.
async fn serve(calls: Calls) -> String {
    let made = Arc::new(Mutex::new(0_usize));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let n = {
                let mut made = made.lock().unwrap_or_else(PoisonError::into_inner);
                *made += 1;
                *made - 1
            };
            let delta = match calls.get(n) {
                Some((name, arguments)) => json!({"tool_calls": [{"index": 0,
                    "id": format!("call-{n}"),
                    "function": {"name": name, "arguments": arguments.to_string()}}]}),
                None => json!({"content": "done"}),
            };
            let chunk = json!({"choices": [{"delta": delta}]});
            async move {
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

/// Runs one turn with `calls` and gives `answer` to each request: with `frame`, a Ratio program's
/// calls in a frame with those fields, in a session in full mode; without, the model's calls in a
/// session in default mode, which has no program.
async fn run(calls: Calls, frame: Option<&str>, answer: PermissionDecision) -> Seen {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = canonical(project.path());
    let program = frame.map(|frame| program(&calls, frame));
    let mode = if program.is_some() {
        PermissionMode::Full
    } else {
        PermissionMode::Default
    };
    let url = serve(calls).await;
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default());
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            max_steps: 0,
            loop_guard: LoopGuardConfig::off(),
            ..crate::common::session_config(
                "question".into(),
                Workspace::new(&root)
                    .unwrap()
                    .with_permissions(permissions.with_mode(mode)),
                data.path().join("journal.jsonl"),
            )
        },
        SessionOptions {
            ratio_harness: program.map(harness),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut asked = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap_or_else(|_| panic!("no event within 30 s: {asked:?}"))
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                options,
                suggested_rule,
                suggested_rules,
                ..
            } => {
                asked.push(Request {
                    tool,
                    summary,
                    options,
                    suggested_rule,
                    suggested_rules,
                });
                session.respond(request_id, answer.clone()).unwrap();
            }
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => {
                panic!("the turn failed: {message}\n{asked:?}")
            }
            _ => {}
        }
    }
    session.stop();
    let written = std::fs::read_to_string(root.join("a.txt")).ok();
    Seen { asked, written }
}

/// A no with a comment: a bare one ends the turn, and the next calls matter here.
fn no() -> PermissionDecision {
    PermissionDecision::deny_with("no")
}

/// A command, a new file and an edit.
fn changes() -> Calls {
    vec![
        ("run_command", json!({"command": "echo hello there"})),
        (
            "write_file",
            json!({"path": "a.txt", "content": "first line\nsecond line"}),
        ),
        (
            "edit_file",
            json!({"path": "b.txt", "old_string": "before", "new_string": "after"}),
        ),
    ]
}

/// What the JSON object after the frame's mark in a question says of the change.
fn change_shown(request: &Request) -> Value {
    let (_, change) = request
        .summary
        .split_once(&format!("{FRAME}: "))
        .unwrap_or_else(|| panic!("no change is shown: {request:?}"));
    serde_json::from_str(change).unwrap_or_else(|e| panic!("{e}: {request:?}"))
}

/// The command, or the path and the change, is in the request, after the text that the same call
/// has outside Ratio: in a frame with a mode of its own and in one with ask rules.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frames_question_shows_the_command_and_the_change() {
    let outside = run(changes(), None, no()).await;
    assert_eq!(outside.asked.len(), 3, "{outside:?}");
    for frame in [
        "permissions: { mode: default }",
        r#"permissions: { ask: ["run_command", "write_file", "edit_file"] }"#,
    ] {
        let seen = run(changes(), Some(frame), no()).await;
        assert_eq!(seen.asked.len(), 3, "{frame}: {seen:?}");
        for (framed, plain) in seen.asked.iter().zip(&outside.asked) {
            assert_eq!(framed.tool, plain.tool, "{frame}");
            assert!(
                framed
                    .summary
                    .starts_with(&format!("{}{FRAME}", plain.summary)),
                "{frame}: {framed:?}, {plain:?}"
            );
        }
        let [command, write, edit] = seen.asked.as_slice() else {
            panic!("{frame}: {seen:?}");
        };
        assert!(
            command.summary.contains("echo hello there"),
            "{frame}: {command:?}"
        );
        assert!(write.summary.contains("a.txt"), "{frame}: {write:?}");
        assert_eq!(
            change_shown(write),
            json!({"content": "first line\nsecond line"}),
            "{frame}"
        );
        assert!(edit.summary.contains("b.txt"), "{frame}: {edit:?}");
        assert_eq!(
            change_shown(edit),
            json!({"old_string": "before", "new_string": "after", "replace_all": false}),
            "{frame}"
        );
        assert_eq!(seen.written, None, "{frame}: a refused call wrote");
    }
}

/// A tool that is neither a file tool nor a command is shown with all it was given.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frames_question_shows_another_tools_arguments() {
    let calls = vec![("update_plan", json!({"goal": "tidy the shelf"}))];
    let frame = r#"permissions: { ask: ["update_plan"] }"#;
    let seen = run(calls, Some(frame), no()).await;
    let [request] = seen.asked.as_slice() else {
        panic!("{seen:?}");
    };
    assert_eq!(change_shown(request), json!({"goal": "tidy the shelf"}));
}

/// Characters that a terminal obeys, or that hide or reorder text, are escaped wherever the call
/// puts them: in the content, the replaced text, the path, the command and another tool's
/// arguments. The change that is shown still says what the call does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frames_question_escapes_what_could_alter_its_display() {
    // DEL, the one-character CSI, a right-to-left override, an isolate, a zero-width space and a
    // tag character, which JSON writes as two escapes.
    const SNEAKY: &str = "a\u{7F}b\u{9B}2Kc\u{202E}d\u{2066}e\u{200B}f\u{E0041}g";
    const SHOWN: &str = r"a\u007fb\u009b2Kc\u202ed\u2066e\u200bf\udb40\udc41g";
    let calls = vec![
        ("write_file", json!({"path": "a.txt", "content": SNEAKY})),
        (
            "edit_file",
            json!({"path": "b\u{202E}.txt", "old_string": SNEAKY, "new_string": "after"}),
        ),
        ("update_plan", json!({"goal": SNEAKY})),
        // No control character: `cmd` refuses a command with one before anything is asked.
        ("run_command", json!({"command": "echo b\u{202E}c"})),
    ];
    let frame =
        r#"permissions: { ask: ["write_file", "edit_file", "update_plan", "run_command"] }"#;
    let seen = run(calls, Some(frame), no()).await;
    let [write, edit, plan, command] = seen.asked.as_slice() else {
        panic!("{seen:?}");
    };
    for request in &seen.asked {
        let raw = |c: char| c.is_control() || (!c.is_ascii() && SNEAKY.contains(c));
        assert!(!request.summary.contains(raw), "{request:?}");
    }
    for request in [write, edit, plan] {
        assert!(request.summary.contains(SHOWN), "{request:?}");
    }
    assert_eq!(change_shown(write), json!({"content": SNEAKY}));
    assert!(edit.summary.contains(r"b\u202e.txt"), "{edit:?}");
    assert_eq!(
        change_shown(edit),
        json!({"old_string": SNEAKY, "new_string": "after", "replace_all": false})
    );
    assert_eq!(change_shown(plan), json!({"goal": SNEAKY}));
    assert!(command.summary.contains(r"echo b\u202ec"), "{command:?}");
}

/// The request offers this call or no, and no rule to save. An answer it did not offer allows the
/// call that was shown and nothing after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_to_a_frames_question_covers_the_call_it_showed() {
    let calls = || -> Calls {
        ["first", "second"]
            .map(|content| ("write_file", json!({"path": "a.txt", "content": content})))
            .into()
    };
    let frame = "permissions: { mode: default }";
    for answer in [
        PermissionDecision::Allow,
        PermissionDecision::AllowForSession,
    ] {
        let seen = run(calls(), Some(frame), answer.clone()).await;
        let shown: Vec<Value> = seen.asked.iter().map(change_shown).collect();
        assert_eq!(
            shown,
            [json!({"content": "first"}), json!({"content": "second"})],
            "{answer:?}"
        );
        for request in &seen.asked {
            assert_eq!(
                request.options,
                [PermissionOption::Allow, PermissionOption::Deny],
                "{answer:?}"
            );
            assert_eq!(request.suggested_rule, None, "{answer:?}");
            assert!(request.suggested_rules.is_empty(), "{answer:?}");
        }
        assert_eq!(seen.written.as_deref(), Some("second"), "{answer:?}");
    }
}
