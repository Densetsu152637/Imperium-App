//! RH-13: the native loop (chat mode) and `std:default` (code mode) behave the same on a fixed
//! list of scripted headless tasks: the same request bodies, tool calls, replies and journal
//! events. A difference that is not in [`EXCLUDED`] fails.

use super::*;

/// One named difference the comparison leaves out, and why. `strip` names the keys removed,
/// `events` the journal event types removed; nothing else is ever ignored.
struct Excluded {
    name: &'static str,
    reason: &'static str,
    strip: &'static [&'static str],
    events: &'static [&'static str],
}

const EXCLUDED: &[Excluded] = &[
    Excluded {
        name: "paths",
        reason: "each run has its own temporary workspace and data folder",
        strip: &[],
        events: &[],
    },
    Excluded {
        name: "clock",
        reason: "wall-clock readings and durations",
        strip: &[
            "at_ms",
            "duration_ms",
            "queue_wait_ms",
            "time_to_first_token_ms",
            "tokens_per_sec",
            "until_unix_ms",
        ],
        events: &[],
    },
    Excluded {
        name: "harness_calls",
        reason: "only code mode runs a harness, so only it reports the harness's own calls",
        strip: &[],
        events: &["harness_call_started", "harness_call_completed"],
    },
    Excluded {
        name: "deltas",
        reason: "how a reply is cut into stream deltas is transport, not behaviour; the whole \
                 reply is compared",
        strip: &[],
        events: &["text_delta", "thinking_delta"],
    },
];

fn normalise(value: &mut Value, paths: &[String]) {
    match value {
        Value::Object(map) => {
            for key in EXCLUDED.iter().flat_map(|e| e.strip) {
                map.remove(*key);
            }
            map.values_mut().for_each(|v| normalise(v, paths));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| normalise(v, paths)),
        Value::String(text) => {
            for path in paths {
                *text = text.replace(path, "{dir}");
            }
        }
        _ => {}
    }
}

/// The task, the model's replies in order, and the files the workspace starts with.
struct Case {
    name: &'static str,
    replies: fn() -> Vec<String>,
}

const CASES: &[Case] = &[
    Case {
        name: "reply only",
        replies: || vec![text_body("Hello.")],
    },
    Case {
        name: "file read",
        replies: || {
            vec![
                tool_call_body("read_file", &json!({"path": "notes.txt"})),
                text_body("The notes say hello."),
            ]
        },
    },
    Case {
        name: "edit",
        replies: || {
            vec![
                tool_call_body("read_file", &json!({"path": "notes.txt"})),
                tool_call_body(
                    "edit_file",
                    &json!({"path": "notes.txt", "old_string": "hello", "new_string": "goodbye"}),
                ),
                text_body("Changed."),
            ]
        },
    },
    Case {
        name: "refused tool",
        replies: || {
            vec![
                tool_call_body("run_command", &json!({"command": "echo hi"})),
                text_body("It was refused."),
            ]
        },
    },
    Case {
        name: "subagent",
        replies: || {
            vec![
                spawn_call(),
                tool_call_body("await_tasks", &json!({})),
                text_body("The parser rejects empty input."),
            ]
        },
    },
];

/// What one run is compared by: the requests sent, the transcript and reply, and the journal.
async fn observed(case: &Case, harness: Option<&str>) -> Value {
    let daemon = Daemon::start(RATIO_ON).await;
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "hello from the notes\n").unwrap();
    let files = tempfile::tempdir().unwrap();
    let recordings = write(
        &files,
        "recordings.json",
        r#"{"replies": [{"brief_contains": "parser test", "report": "Empty input."}]}"#,
    );
    let journal = files.path().join("events.jsonl").display().to_string();
    let (url, seen) = endpoint((case.replies)()).await;
    let mut extra = vec![
        "--sandbox",
        "none",
        "--json",
        "--context-tokens",
        "32768",
        "--journal",
        &journal,
        "--subagent-replay",
        &recordings,
    ];
    if let Some(harness) = harness {
        extra.extend(["--harness", harness]);
    }
    let outcome = daemon
        .run(&run_args("Do the task.", workspace.path(), &url, &extra))
        .await;
    assert_eq!(outcome.code, 0, "{}: {:#}", case.name, outcome.json);
    let events: Vec<Value> = std::fs::read_to_string(&journal)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| {
            let kind = event["event"]["type"].as_str().unwrap_or_default();
            !EXCLUDED.iter().any(|e| e.events.contains(&kind))
        })
        .collect();
    let mut seen = json!({
        "requests": seen.lock().unwrap().clone(),
        "transcript": outcome.json["transcript"].clone(),
        "final_reply": outcome.json["final_reply"].clone(),
        "journal": events,
    });
    let mut paths = Vec::new();
    for dir in [workspace.path(), daemon.data.path(), files.path()] {
        // Both as given and resolved: a temporary folder is often reached through a link.
        paths.push(dir.display().to_string());
        if let Ok(real) = dir.canonicalize() {
            let real = real.display().to_string();
            // As people write it, which differs from both where the folder was given by a short
            // name (`RUNNER~1` on Windows).
            if let Some(plain) = real.strip_prefix(r"\\?\") {
                paths.push(plain.to_owned());
            }
            paths.push(real);
        }
    }
    paths.sort_by_key(|p| std::cmp::Reverse(p.len()));
    normalise(&mut seen, &paths);
    seen
}

#[tokio::test]
async fn std_default_behaves_as_the_native_loop() {
    assert!(CASES.len() >= 5);
    for excluded in EXCLUDED {
        assert!(!excluded.reason.is_empty(), "{}", excluded.name);
    }
    for case in CASES {
        let native = observed(case, None).await;
        let std = observed(case, Some("std:default")).await;
        for part in ["requests", "transcript", "final_reply", "journal"] {
            assert_eq!(native[part], std[part], "{}: {part} differs", case.name);
        }
    }
}
