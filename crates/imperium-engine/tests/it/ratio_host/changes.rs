use super::*;

/// A change set that answers one file.
#[derive(Debug)]
struct OneChange;

impl imperium_engine::turn_changes::ChangeSource for OneChange {
    fn changes(&self) -> imperium_engine::turn_changes::ChangeFuture {
        Box::pin(async {
            Ok(imperium_engine::turn_changes::ChangeReport {
                changes: vec![imperium_engine::turn_changes::Change {
                    path: "src/lib.rs".into(),
                    status: "modified",
                    before: Some("aaa".into()),
                    after: Some("bbb".into()),
                    large: false,
                    source: imperium_engine::turn_changes::Source::Command,
                    possible: Vec::new(),
                }],
                total: 1,
                truncated: false,
                unwatched_folders: 0,
            })
        })
    }
}

fn changes_host(rt: &tokio::runtime::Runtime, scope: Scope, with_source: bool) -> Arc<RatioHost> {
    let mut config = HostConfig::new(rt.handle().clone(), scope);
    config.headless = true;
    if with_source {
        config.changes = Some(Arc::new(OneChange));
    }
    RatioHost::new(config)
}

fn tool_scope() -> Scope {
    let mut scope = session_scope();
    scope.tools = ratio::frame::ToolSet::of(ratio::frame::ToolPat::parse("turn.changes"));
    scope
}

#[test]
fn turn_changes_answers_the_change_set_as_untrusted_text_when_the_scope_allows_it() {
    let rt = runtime();
    let scope = tool_scope();
    let host = changes_host(&rt, scope.clone(), true);
    let frame = root_frame(&scope);
    let cancel = CancelToken::new();
    let answered = ratio::block_on(Arc::clone(&host).call_tool(
        frame.clone(),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ))
    .expect("answered");
    let text = answered
        .value
        .field("text")
        .and_then(|v| v.as_text().map(str::to_owned));
    let json: serde_json::Value = serde_json::from_str(&text.expect("a text field")).unwrap();
    assert_eq!(json["untrusted"], true);
    assert_eq!(json["changes"][0]["path"], "src/lib.rs");
    assert_eq!(json["changes"][0]["source"], "command");
    assert_eq!(json["changes"][0]["before"], "aaa");
    // The tool is had where the scope allows it; no other is.
    let has = |name: &str| {
        ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op("tools.has", vec![("name", Value::text(name))]),
        ))
        .expect("answered")
        .as_bool()
    };
    assert_eq!(has("turn.changes"), Some(true));
    assert_eq!(has("web_search"), Some(false));
}

#[test]
fn turn_changes_is_refused_outside_the_scope_and_without_a_change_set() {
    let rt = runtime();
    let cancel = CancelToken::new();
    // The scope has no tools: attenuation refuses it. (A session's own scope allows every tool.)
    let mut scope = session_scope();
    scope.tools = ratio::frame::ToolSet::none();
    let host = changes_host(&rt, scope.clone(), true);
    let refused = ratio::block_on(Arc::clone(&host).call_tool(
        root_frame(&scope),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ));
    assert!(
        matches!(refused, Err(HostError::Denied { .. })),
        "{refused:?}"
    );
    let has = ratio::block_on(Arc::clone(&host).operate(
        root_frame(&scope),
        effect(&cancel),
        op("tools.has", vec![("name", Value::text("turn.changes"))]),
    ))
    .expect("answered");
    assert_eq!(has.as_bool(), Some(false));
    // The scope allows it, but the session has no change set.
    let scope = tool_scope();
    let host = changes_host(&rt, scope.clone(), false);
    let missing = ratio::block_on(Arc::clone(&host).call_tool(
        root_frame(&scope),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ));
    assert!(
        matches!(missing, Err(HostError::NotFound { .. })),
        "{missing:?}"
    );
}

const PROBE_CHANGES: &str = r#"meta { name: "probe_changes", version: "0.1.0", description: "RatioHost test probe: reads the turn's changes" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let r = tools.call_tool("turn.changes", json.encode({}))
  { text: r.text, status: ReplyStatus.done }
}
"#;

/// A change set whose one file can be swapped between runs.
#[derive(Debug)]
struct Swappable(Mutex<&'static str>);

impl imperium_engine::turn_changes::ChangeSource for Swappable {
    fn changes(&self) -> imperium_engine::turn_changes::ChangeFuture {
        let path = *lock(&self.0);
        Box::pin(async move {
            Ok(imperium_engine::turn_changes::ChangeReport {
                changes: vec![imperium_engine::turn_changes::Change {
                    path: path.into(),
                    status: "added",
                    before: None,
                    after: Some("ccc".into()),
                    large: false,
                    source: imperium_engine::turn_changes::Source::Mcp,
                    possible: Vec::new(),
                }],
                total: 1,
                truncated: false,
                unwatched_folders: 0,
            })
        })
    }
}

/// `turn.changes` is a tool call like any other, so a recorded turn replays it from the tape: a
/// replay after the files changed answers what was recorded, not what is on disk now.
#[test]
fn a_replay_answers_the_recorded_change_set_not_the_files_as_they_are_now() {
    let rt = runtime();
    let scope = tool_scope();
    let program = probe("probe_changes", PROBE_CHANGES);
    let source = Arc::new(Swappable(Mutex::new("recorded.txt")));
    let host_over = |source: &Arc<Swappable>| {
        let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
        config.headless = true;
        config.changes =
            Some(Arc::clone(source) as Arc<dyn imperium_engine::turn_changes::ChangeSource>);
        RatioHost::new(config)
    };
    let input = TurnInput {
        message: "go".to_owned(),
        index: 0,
        resumed: false,
    };
    let key = [7u8; 32];
    let recorded = ratio::block_on(run_turn_with(
        &host_over(&source),
        &program,
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(imperium_engine::ratio::TapeMode::Record { key }),
        },
    ))
    .expect("the turn starts");
    let first = recorded.reply.expect("replies").text;
    assert!(first.contains("recorded.txt"), "{first}");
    let tape = recorded.tape.expect("a tape was recorded");

    // The files change; the replay still answers the recorded set.
    *lock(&source.0) = "changed-since.txt";
    let replayed = ratio::block_on(run_turn_with(
        &host_over(&source),
        &program,
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(imperium_engine::ratio::TapeMode::Replay { tape, key }),
        },
    ))
    .expect("the turn starts");
    let again = replayed.reply.expect("replays").text;
    assert_eq!(again, first);
    assert!(!again.contains("changed-since"), "{again}");
}

/// A change set that cannot be made is an error the program sees, never an empty list.
#[derive(Debug)]
struct Unavailable;

impl imperium_engine::turn_changes::ChangeSource for Unavailable {
    fn changes(&self) -> imperium_engine::turn_changes::ChangeFuture {
        Box::pin(async { Err("the session's folders are not in a git repository".to_string()) })
    }
}

#[test]
fn a_change_set_that_cannot_be_made_is_an_error_naming_why() {
    let rt = runtime();
    let scope = tool_scope();
    let mut config = HostConfig::new(rt.handle().clone(), scope.clone());
    config.changes = Some(Arc::new(Unavailable));
    let host = RatioHost::new(config);
    let cancel = CancelToken::new();
    let failed = ratio::block_on(Arc::clone(&host).call_tool(
        root_frame(&scope),
        effect(&cancel),
        call("turn.changes", "tools.call_tool"),
    ));
    match failed {
        Err(HostError::Invalid { message }) => {
            assert!(message.contains("not in a git repository"), "{message}")
        }
        other => panic!("expected an error, got {other:?}"),
    }
}
