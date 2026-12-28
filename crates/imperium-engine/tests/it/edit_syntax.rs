//! What `edit_file` and `write_file` say when the change broke the file's syntax.

use imperium_tools::{Invocation, Workspace, without_content};
use serde_json::{Value, json};

const UNCLOSED: &str = "syntax check: this change left the `{` on line";

async fn call(workspace: &Workspace, tool: &str, arguments: Value) -> String {
    Invocation::parse(tool, &arguments.to_string())
        .unwrap()
        .execute(workspace)
        .await
        .unwrap()
}

/// Writes `text` to `path` outside the tools, then replaces `old` with `new` through them.
async fn edit(path: &str, text: &str, old: &str, new: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(path), text).unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let arguments = json!({"path": path, "old_string": old, "new_string": new});
    call(&workspace, "edit_file", arguments).await
}

fn note(result: &str) -> Option<&str> {
    result
        .lines()
        .find(|line| line.starts_with("syntax check:"))
}

#[tokio::test]
async fn an_edit_that_loses_a_closing_brace_names_the_line_and_the_brace() {
    // The file, the text the edit drops the brace from, and the line of the brace left open.
    let cases = [
        (
            "a.rs",
            "fn a() {\n    if true {\n        b();\n    }\n}\n",
            "b();\n    }\n",
            "b();\n",
            2,
        ),
        (
            "a.ts",
            "function a() {\n  if (x) {\n    b();\n  }\n}\n",
            "b();\n  }\n",
            "b();\n",
            2,
        ),
        ("a.js", "const a = {\n  b: 1,\n};\n", "\n};", "\n;", 1),
        ("a.py", "a = {\n    'b': 1,\n}\n", "1,\n}", "1,\n", 1),
        (
            "a.json",
            "{\n  \"a\": {\n    \"b\": 1\n  }\n}\n",
            "1\n  }\n",
            "1\n",
            2,
        ),
        ("a.toml", "a = { b = 1 }\n", "1 }", "1", 1),
    ];
    for (path, text, old, new, line) in cases {
        let result = edit(path, text, old, new).await;
        let found = note(&result).unwrap_or_else(|| panic!("{path}: {result}"));
        assert!(found.starts_with(UNCLOSED), "{path}: {found}");
        assert!(found.contains(&format!("line {line}")), "{path}: {found}");
        assert!(found.contains('}'), "{path}: {found}");
        assert!(result.starts_with("edited "), "{result}");
        assert!(!without_content(&result).contains("syntax"), "{result}");
    }
}

#[tokio::test]
async fn an_edit_of_an_already_broken_unknown_or_generated_file_says_nothing() {
    for (path, text) in [
        ("broken.rs", "fn a() {\n    old();\n"),
        ("a.txt", "{ old() }\n"),
        ("a.rs", "// @generated\nfn a() { old() }\n"),
        ("a.min.js", "a(function(){ old() })\n"),
    ] {
        let result = edit(path, text, "old()", "new( {").await;
        assert_eq!(note(&result), None, "{path}: {result}");
    }
    let huge = format!("fn a() {{ old() }}\n{}", "// filler\n".repeat(60_000));
    let result = edit("huge.rs", &huge, "old()", "new( {").await;
    assert_eq!(note(&result), None, "{result}");
}

#[tokio::test]
async fn an_edit_that_keeps_the_syntax_whole_says_nothing() {
    let result = edit("a.rs", "fn a() {\n    old();\n}\n", "old()", "new('{')").await;
    assert_eq!(note(&result), None, "{result}");
}

#[tokio::test]
async fn write_file_says_so_for_a_new_file_and_for_a_file_it_broke() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let write = |content: &str| json!({"path": "a.json", "content": content});

    let new = call(&workspace, "write_file", write("{\"a\": [1}\n")).await;
    assert_eq!(
        note(&new),
        Some(
            "syntax check: this change left a `}` on line 1 where `]` was expected for the `[` \
             on line 1"
        ),
        "{new}"
    );
    // It was broken before this write.
    let still = call(&workspace, "write_file", write("{\"a\": 2\n")).await;
    assert_eq!(note(&still), None, "{still}");

    call(&workspace, "write_file", write("{}\n")).await;
    let broke = call(&workspace, "write_file", write("{\n")).await;
    assert!(note(&broke).is_some(), "{broke}");
    assert!(broke.starts_with("wrote 2 bytes to a.json ("), "{broke}");
    assert_eq!(without_content(&broke), "wrote 2 bytes to a.json");
}
