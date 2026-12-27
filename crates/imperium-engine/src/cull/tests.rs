use imperium_api::{ChatMessage, FunctionCall, ToolCall};
use serde_json::{Value, json};

use super::*;

/// A conversation with one call per assistant message, each followed by its result.
#[derive(Default)]
struct Script {
    messages: Vec<ChatMessage>,
    book: CullBook,
    calls: usize,
}

fn tool_call(id: &str, tool: &str, args: &Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        kind: "function".into(),
        function: FunctionCall {
            name: tool.into(),
            arguments: args.to_string(),
        },
    }
}

impl Script {
    /// Several calls in one assistant message; each result is long unless given.
    fn group(&mut self, calls: &[(&str, Value, bool, &str)]) -> Vec<usize> {
        let ids: Vec<String> = calls
            .iter()
            .map(|_| {
                self.calls += 1;
                format!("c{}", self.calls)
            })
            .collect();
        self.messages.push(ChatMessage::Assistant {
            content: None,
            tool_calls: ids
                .iter()
                .zip(calls)
                .map(|(id, (tool, args, ..))| tool_call(id, tool, args))
                .collect(),
        });
        ids.into_iter()
            .zip(calls)
            .map(|(id, (_, _, ok, text))| {
                self.book.facts.entry(id.clone()).or_default().ok = Some(*ok);
                self.messages.push(ChatMessage::Tool {
                    tool_call_id: id,
                    content: (*text).into(),
                });
                self.messages.len() - 1
            })
            .collect()
    }

    fn call(&mut self, tool: &str, args: Value) -> usize {
        let text = format!("{tool} {args} {}", "word ".repeat(400));
        self.group(&[(tool, args, true, &text)])[0]
    }

    fn fill(&mut self, count: usize) {
        for n in 0..count {
            self.call(
                "run_command",
                json!({"command": format!("fill {n} {}", self.calls)}),
            );
        }
    }

    fn classify_in(&self, window: u64, kept: &[usize]) -> Vec<Candidate> {
        classify(
            &self.messages,
            &self.book,
            &Context {
                window,
                keep_calls: KEEP_CALLS,
                after_calls: AFTER_CALLS,
                scope_of: &|_| 0,
                open_scope: 1,
                kept: &|index| kept.contains(&index),
                provenance: &|_| Provenance::default(),
                declared: None,
            },
        )
    }

    fn signal_at(&self, message: usize) -> Option<Signal> {
        self.classify_in(100_000, &[])
            .iter()
            .find(|c| c.message == message && c.class != Class::Elide)
            .map(|c| c.signal)
    }
}

#[test]
fn a_read_then_an_edit_is_superseded_unless_the_edit_failed() {
    for ok in [true, false] {
        let mut s = Script::default();
        let read = s.call("read_file", json!({"path": "a.rs"}));
        s.group(&[("edit_file", json!({"path": "./a.rs"}), ok, "done")]);
        s.fill(4);
        assert_eq!(s.signal_at(read), ok.then_some(Signal::S1));
    }
}

#[test]
fn a_retried_failure_and_a_duplicate_drop() {
    let mut s = Script::default();
    let long = "boom ".repeat(400);
    let failed = s.group(&[("run_command", json!({"command": "t"}), false, &long)])[0];
    s.call("run_command", json!({"command": "t"}));
    let first = s.group(&[("web_fetch", json!({"url": "u"}), true, &long)])[0];
    s.group(&[("web_fetch", json!({"url": "v"}), true, &long)]);
    s.fill(4);
    assert_eq!(s.signal_at(failed), Some(Signal::S2));
    assert_eq!(s.signal_at(first), Some(Signal::S3));
}

#[test]
fn different_provenance_is_no_duplicate() {
    let mut s = Script::default();
    let long = "same ".repeat(400);
    let first = s.group(&[("web_fetch", json!({"url": "u"}), true, &long)])[0];
    s.group(&[("web_fetch", json!({"url": "v"}), true, &long)]);
    s.fill(4);
    for part in 0..3 {
        let found = classify(
            &s.messages,
            &s.book,
            &Context {
                window: 100_000,
                keep_calls: KEEP_CALLS,
                after_calls: AFTER_CALLS,
                scope_of: &|_| 0,
                open_scope: 1,
                kept: &|_| false,
                provenance: &|index| {
                    let other = index == first;
                    Provenance {
                        label: if other && part == 0 {
                            "web".into()
                        } else {
                            String::new()
                        },
                        untrusted: other && part == 1,
                        local_only: other && part == 2,
                    }
                },
                declared: None,
            },
        );
        assert!(found.iter().all(|c| c.signal != Signal::S3));
    }
}

#[test]
fn a_search_is_consumed_only_through_its_hit_list() {
    for hits in [vec!["src/a.rs".to_string()], Vec::new()] {
        let mut s = Script::default();
        let grep = s.call("grep", json!({"pattern": "x"}));
        s.book.facts.get_mut("c1").unwrap().hits = hits.clone();
        s.call("read_file", json!({"path": "src/a.rs"}));
        s.fill(8);
        let expected = if hits.is_empty() {
            Signal::S5
        } else {
            Signal::S4
        };
        assert_eq!(s.signal_at(grep), Some(expected));
    }
}

#[test]
fn aged_recall_and_write_signals() {
    let mut s = Script::default();
    let aged = s.call("web_fetch", json!({"url": "u"}));
    let recall = s.call("recall_scope", json!({"id": "1"}));
    s.call(
        "write_file",
        json!({"path": "b", "content": "line ".repeat(400)}),
    );
    s.fill(8);
    assert_eq!(s.signal_at(aged), Some(Signal::S5));
    assert_eq!(s.signal_at(recall), Some(Signal::S7));
    assert!(
        s.classify_in(100_000, &[])
            .iter()
            .any(|c| c.signal == Signal::S8 && c.class == Class::Elide)
    );
}

#[test]
fn protections_give_no_candidate() {
    let mut s = Script::default();
    let kept = s.call("web_fetch", json!({"url": "pinned"}));
    let plan = s.call("update_plan", json!({}));
    let small = s.group(&[("web_fetch", json!({"url": "s"}), true, "ok")])[0];
    let denied = s.call("web_fetch", json!({"url": "d"}));
    s.book.facts.get_mut("c4").unwrap().denied = true;
    let running = s.call("run_command", json!({"command": "serve"}));
    s.book.facts.get_mut("c5").unwrap().running = true;
    s.fill(9);
    let newest = s.call("web_fetch", json!({"url": "new"}));
    let found = s.classify_in(100_000, &[kept]);
    for message in [kept, plan, small, denied, running, newest] {
        assert!(found.iter().all(|c| c.message != message), "{message}");
    }
}

#[test]
fn the_newest_read_of_a_working_path_stays() {
    let mut s = Script::default();
    let read = s.call("read_file", json!({"path": "w.rs"}));
    s.fill(3);
    s.call("edit_file", json!({"path": "other"}));
    s.fill(1);
    s.call("write_file", json!({"path": "z"}));
    s.fill(4);
    let found = classify(
        &s.messages,
        &s.book,
        &Context {
            window: 100_000,
            keep_calls: KEEP_CALLS,
            after_calls: 20,
            scope_of: &|_| 1,
            open_scope: 1,
            kept: &|_| false,
            provenance: &|_| Provenance::default(),
            declared: None,
        },
    );
    assert!(found.iter().all(|c| c.message != read));
}

#[test]
fn parallel_calls_are_classified_per_result() {
    let mut s = Script::default();
    let long = "word ".repeat(400);
    let results = s.group(&[
        ("recall_scope", json!({"id": "1"}), true, &long),
        ("run_command", json!({"command": "a"}), true, "ok"),
    ]);
    s.fill(4);
    assert_eq!(s.signal_at(results[0]), Some(Signal::S7));
    assert_eq!(s.signal_at(results[1]), None);
}

#[test]
fn the_thrash_guard_protects_a_key_fetched_twice() {
    let mut s = Script::default();
    let aged = s.call("web_fetch", json!({"url": "u"}));
    s.fill(8);
    let candidate = s.classify_in(100_000, &[])[0].clone();
    assert_eq!(candidate.message, aged);
    s.book.record(&candidate, 9);
    s.book.fetched_again(&candidate.key, 10, AFTER_CALLS);
    assert!(s.book.protected.is_empty());
    s.book.fetched_again(&candidate.key, 11, AFTER_CALLS);
    assert!(s.book.protected.contains(&candidate.key));
    s.book.scope_ended();
    assert!(s.book.protected.is_empty());
}

#[test]
fn ids_are_never_reused_across_a_restore() {
    let mut s = Script::default();
    s.call("web_fetch", json!({"url": "u"}));
    s.fill(8);
    let candidate = s.classify_in(100_000, &[])[0].clone();
    let mut restored = CullBook::default();
    restored.raise_floor(7);
    assert_eq!(restored.record(&candidate, 1), 8);
    assert_eq!(restored.entry(8).map(|e| e.signal), Some(Signal::S5));
}

#[test]
fn thresholds_scale_with_the_window() {
    assert_eq!(Budgets::of(4_096).min_item, 32);
    assert_eq!(Budgets::of(200_000).min_item, 200);
    let mut s = Script::default();
    let text = "word ".repeat(100);
    let result = s.group(&[("web_fetch", json!({"url": "u"}), true, &text)])[0];
    s.fill(8);
    assert!(
        s.classify_in(8_000, &[])
            .iter()
            .any(|c| c.message == result)
    );
    assert!(
        s.classify_in(200_000, &[])
            .iter()
            .all(|c| c.message != result)
    );
}

#[test]
fn keys_ignore_separators_and_dot_segments() {
    assert_eq!(normalise(".\\src\\.\\a.rs"), "src/a.rs");
}

#[test]
fn a_declaration_covers_only_the_calls_in_its_range() {
    let mut s = Script::default();
    let results: Vec<usize> = (0..7)
        .map(|n| s.call("read_file", json!({"path": format!("f{n}.rs")})))
        .collect();
    let declared = Declared {
        from: results[1] - 1,
        since: results[3] - 1,
        keep: ["f2.rs".to_string()].into(),
    };
    let scope_of = |_: usize| 0;
    let kept = |_: usize| false;
    let provenance = |_: usize| Provenance::default();
    let found = classify(
        &s.messages,
        &s.book,
        &Context {
            window: 30_000,
            keep_calls: KEEP_CALLS,
            after_calls: AFTER_CALLS,
            scope_of: &scope_of,
            open_scope: 0,
            kept: &kept,
            provenance: &provenance,
            declared: Some(&declared),
        },
    );
    let found: Vec<(usize, Signal)> = found.iter().map(|c| (c.message, c.signal)).collect();
    assert_eq!(found, [(results[1], Signal::S6)]);
}
