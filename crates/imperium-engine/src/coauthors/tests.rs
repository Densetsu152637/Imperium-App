use super::*;
use imperium_tools::{Invocation, Workspace};

async fn edit(root: &Path, model: &str, tool: &str, args: serde_json::Value) {
    let workspace = Workspace::new(root).unwrap();
    let call = Invocation::parse(tool, &args.to_string()).unwrap();
    observe(
        &root.join("s.jsonl"),
        model,
        Mode::default(),
        call.execute(&workspace),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn verified_edits_survive_recovery_but_not_commit_or_human_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let journal = root.join("s.jsonl");
    let credits = |mode| Credits::collect(&journal, root, ["a"].into_iter(), mode);
    edit(
        root,
        "qwen4",
        "write_file",
        serde_json::json!({"path":"a","content":"one two"}),
    )
    .await;
    edit(
        root,
        "claude-haiku-5-5",
        "edit_file",
        serde_json::json!({"path":"a","old_string":"two","new_string":"three"}),
    )
    .await;
    let expected = "Work\n\nCo-authored-by: Haiku 5.5 <haiku-5.5@imperium.invalid>\nCo-authored-by: Qwen 4 <qwen-4@imperium.invalid>";
    assert_eq!(credits(Mode::default()).message("Work"), expected);
    assert_eq!(credits(Mode::default()).message(expected), expected);
    assert_eq!(credits(Mode::Off).message("Work"), "Work");
    assert_eq!(
        credits(Mode::Imperium).message("Work\n\nImperium-Auto-Fix: session s"),
        "Work\n\nImperium-Auto-Fix: session s\nCo-authored-by: Imperium <imperium@imperium.invalid>"
    );
    assert_eq!(
        Credits::collect(&journal, root, ["b"].into_iter(), Mode::default()).message("Work"),
        "Work"
    );
    fs::write(root.join("a"), "human").unwrap();
    assert_eq!(credits(Mode::default()).message("Work"), "Work");
    edit(
        root,
        "Astra-6.3",
        "edit_file",
        serde_json::json!({"path":"a","old_string":"human","new_string":"updated"}),
    )
    .await;
    let final_commit = credits(Mode::default());
    assert_eq!(
        final_commit.message("Work"),
        "Work\n\nCo-authored-by: Astra 6.3 <astra-6.3@imperium.invalid>"
    );
    final_commit.committed();
    assert_eq!(credits(Mode::default()).message("Work"), "Work");
}

#[test]
fn guidance_uses_the_selected_credit_without_leaking_an_endpoint() {
    assert!(!guidance(Mode::Off, "qwen4").contains("Co-authored-by"));
    assert!(!guidance(Mode::Models, "private/secret").contains("secret"));
    assert!(guidance(Mode::Imperium, "qwen4").contains("Imperium <imperium@imperium.invalid>"));
    assert!(guidance(Mode::Models, "qwen4").contains("Qwen 4 <qwen-4@imperium.invalid>"));
}

#[tokio::test]
async fn replacement_retires_old_credits_and_unknown_models_never_leak() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let journal = root.join("s.jsonl");
    let current = || Credits::collect(&journal, root, ["a"].into_iter(), Mode::default());
    edit(
        root,
        "qwen4",
        "write_file",
        serde_json::json!({"path":"a","content":"one"}),
    )
    .await;
    edit(
        root,
        "Astra-6.3",
        "edit_file",
        serde_json::json!({"path":"a","old_string":"one","new_string":"two"}),
    )
    .await;
    let existing = "Title\n\nSigned-off-by: Dev <dev@example.invalid>\nco-authored-by: Astra 6.3 <astra-6.3@imperium.invalid>";
    assert_eq!(current().message(existing), existing);
    edit(
        root,
        "/private/token",
        "write_file",
        serde_json::json!({"path":"a","content":"three"}),
    )
    .await;
    assert_eq!(current().message("Title"), "Title");
    let another = root.join("another.jsonl");
    let other = Credits::collect(&another, root, ["a"].into_iter(), Mode::Imperium);
    assert_eq!(other.message("Title"), "Title");
}

#[tokio::test]
async fn only_untouched_bytes_keep_the_previous_contributor() {
    for (before, old, new, all, keeps) in [
        ("abc", "abc", "defg", false, false),
        ("abc", "a", "xyz", false, true),
        ("abc", "abc", "", false, false),
        ("abc", "a", "", false, true),
        ("a\r\nb\r\n", "a\nb\n", "other\n", false, false),
        ("a\r\nb\r\n", "a", "long\n", false, true),
        ("aa", "a", "xyz", true, false),
        ("axa", "a", "", true, true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        edit(
            root,
            "qwen4",
            "write_file",
            serde_json::json!({"path":"a","content":before}),
        )
        .await;
        edit(
            root,
            "Astra-6.3",
            "edit_file",
            serde_json::json!({
                "path":"a","old_string":old,"new_string":new,"replace_all":all
            }),
        )
        .await;
        let message =
            Credits::collect(&root.join("s.jsonl"), root, ["a"].into_iter(), Mode::Models)
                .message("Edit");
        assert!(message.contains("Astra 6.3"), "{message}");
        assert_eq!(
            message.contains("Qwen 4"),
            keeps,
            "{before:?} {old:?} {new:?}"
        );
    }
}

#[tokio::test]
async fn attribution_does_not_depend_on_the_text_diff_preview() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join("a");
    let large = (1 << 20) + 1;
    let message = || {
        Credits::collect(&root.join("s.jsonl"), root, ["a"].into_iter(), Mode::Models)
            .message("Write")
    };
    for (bytes, model, name) in [
        (vec![0xff; 3], "qwen4", "Qwen 4"),
        (vec![b'a'; large], "astra6", "Astra 6"),
    ] {
        fs::write(&file, bytes).unwrap();
        edit(
            root,
            model,
            "write_file",
            serde_json::json!({"path":"a","content":"xyz"}),
        )
        .await;
        assert!(message().contains(name));
    }
    fs::write(&file, vec![b'a'; large]).unwrap();
    edit(
        root,
        "qwen4",
        "write_file",
        serde_json::json!({"path":"a","content":"b".repeat(large)}),
    )
    .await;
    edit(
        root,
        "Astra-6.3",
        "write_file",
        serde_json::json!({"path":"a","content":"b".repeat(large)}),
    )
    .await;
    assert!(message().contains("Qwen 4"));
    assert!(!message().contains("Astra"));
}
