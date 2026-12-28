//! `codeq` with the syntax backend, on small projects in four languages.

use std::path::Path;

use imperium_api::{ToolContext, ToolEvent, ToolProvider};
use imperium_tools::Workspace;
use imperium_tools::codeq::{CodeqTool, NAME};
use serde_json::json;

const FILLER: &str = "// filler that a reader pays for when it opens the whole file\n";

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

const RUST: &str = r#"pub trait Shape { fn area(&self) -> u32; }
pub struct Square;
impl Shape for Square { fn area(&self) -> u32 { side() * side() } }
pub fn side() -> u32 { 2 }
pub fn total() -> u32 { Square.area() }
pub fn report() { println!("{}", total()); }
#[test]
fn checks_total() { assert_eq!(total(), 4); }
"#;
const TYPESCRIPT: &str = r#"export interface Shape { area(): number }
export class Square implements Shape { area() { return side() * side(); } }
export function side() { return 2; }
export const total = () => new Square().area();
export function report() { console.log(total()); }
it("checks total", () => { expect(total()).toBe(4); });
"#;
const PYTHON: &str = r#"class Shape:
    def area(self): ...

class Square(Shape):
    def area(self):
        return side() * side()

def side():
    return 2

def total():
    return Square().area()

def report():
    print(total())

def test_total():
    assert total() == 4
"#;
const GO: &str = r#"package shapes

func side() int { return 2 }

func total() int { return side() * side() }

func report() { println(total()) }
"#;
const GO_TEST: &str = r#"package shapes

import "testing"

func TestTotal(t *testing.T) { if total() != 4 { t.Fail() } }
"#;

fn fixtures() -> Vec<(&'static str, tempfile::TempDir)> {
    vec![
        ("rust", project(&[("src/lib.rs", RUST)])),
        ("typescript", project(&[("src/shapes.test.ts", TYPESCRIPT)])),
        ("python", project(&[("shapes.py", PYTHON)])),
        (
            "go",
            project(&[("shapes.go", GO), ("shapes_test.go", GO_TEST)]),
        ),
    ]
}

async fn call(root: &Path, arguments: serde_json::Value) -> Result<String, String> {
    let tool = CodeqTool::new(Workspace::new(root).unwrap(), None);
    let emit = |_: ToolEvent| {};
    let context = ToolContext {
        root,
        emit: &emit,
        sampler: None,
    };
    let output = tool
        .call_marked(&context, NAME, &arguments.to_string())
        .await?;
    assert!(!output.authoritative, "syntax alone proves nothing");
    Ok(output.text)
}

#[tokio::test]
async fn every_query_answers_in_each_language_and_is_labelled_heuristic() {
    for (lang, dir) in fixtures() {
        for (query, symbol, expected) in [
            ("definition", "total", "total"),
            ("references", "total", "total("),
            ("callers", "total", "in report"),
            ("callees", "total", "calls "),
            ("impact", "side", "depth 2"),
            ("tests", "side", "total"),
        ] {
            let out = call(dir.path(), json!({"query": query, "symbol": symbol}))
                .await
                .unwrap();
            assert!(out.contains("[heuristic:"), "{lang} {query}: {out}");
            assert!(out.contains(&format!("({lang})")), "{out}");
            assert!(out.contains(expected), "{lang} {query}: {out}");
        }
        let out = call(
            dir.path(),
            json!({"query": "implementations", "symbol": "Shape"}),
        )
        .await
        .unwrap();
        let expected = if lang == "go" {
            "unresolved"
        } else {
            "implemented by Square"
        };
        assert!(out.contains(expected), "{lang}: {out}");
    }
}

#[tokio::test]
async fn an_unclear_or_unknown_language_is_reported() {
    let dir = project(&[("a.py", "def f(): pass\n"), ("b.go", "package b\n")]);
    let error = call(dir.path(), json!({"query": "definition", "symbol": "f"}))
        .await
        .unwrap_err();
    assert!(error.contains("ambiguous"), "{error}");
    let by_path = json!({"query": "definition", "symbol": "f", "path": "a.py"});
    assert!(call(dir.path(), by_path).await.unwrap().contains("a.py:1"));
    let unknown = json!({"query": "definition", "symbol": "f", "lang": "cobol"});
    let error = call(dir.path(), unknown).await.unwrap_err();
    assert!(error.contains("unsupported"), "{error}");
    let empty = project(&[("notes.txt", "f")]);
    let error = call(empty.path(), json!({"query": "definition", "symbol": "f"}))
        .await
        .unwrap_err();
    assert!(error.contains("unsupported"), "{error}");
}

#[tokio::test]
async fn it_reads_only_inside_the_working_folders() {
    let outside = project(&[("secret.py", "def hidden(): pass\n")]);
    let dir = project(&[("a.py", "x = 1\n")]);
    let escape = json!({"query": "definition", "symbol": "hidden",
        "path": outside.path().join("secret.py")});
    assert!(call(dir.path(), escape).await.is_err());
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(outside.path(), dir.path().join("link"));
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(outside.path(), dir.path().join("link"));
    if linked.is_ok() {
        let out = call(
            dir.path(),
            json!({"query": "definition", "symbol": "hidden"}),
        )
        .await
        .unwrap();
        assert!(out.contains("none found"), "{out}");
    }
    let tool = CodeqTool::new(Workspace::new(dir.path()).unwrap(), None);
    assert!(tool.read_only(NAME));
    let check = tool
        .check(NAME, r#"{"query": "callers", "symbol": "f"}"#)
        .unwrap();
    assert!(!check.ask && check.command.is_none());
}

/// CI5: tool output against what grep and whole-file reads return, counted as bytes / 4 with no
/// model. The fixed structural set is below, the plain-lookup set after it.
#[tokio::test]
async fn structural_answers_cost_less_than_grep_and_reads() {
    let tokens = |text: &str| text.len() / 4;
    let padding = FILLER.repeat(60);
    let sources = [
        ("rust", "a.rs", RUST.to_owned()),
        ("typescript", "a.ts", TYPESCRIPT.to_owned()),
        ("python", "a.py", PYTHON.to_owned()),
        ("go", "a.go", GO.to_owned()),
    ];
    let structural = [
        ("callers", "total"),
        ("callees", "total"),
        ("impact", "side"),
    ];
    let (mut with_tool, mut without, mut plain_grep, mut plain_tool) = (0, 0, 0, 0);
    for (lang, name, source) in sources {
        let comment = if lang == "python" { "#" } else { "//" };
        let source = source + &padding.replace("//", comment);
        let dir = project(&[(name, source.as_str())]);
        let grep = |word: &str| -> String {
            source
                .lines()
                .enumerate()
                .filter(|(_, line)| line.contains(word))
                .map(|(number, line)| format!("{name}:{}:{line}\n", number + 1))
                .collect()
        };
        for (query, symbol) in structural {
            let out = call(dir.path(), json!({"query": query, "symbol": symbol}))
                .await
                .unwrap();
            with_tool += tokens(&out);
            without += tokens(&grep(symbol)) + tokens(&source);
        }
        // Plain lookups: the text of one line. grep answers them, so the tool must not be needed.
        for word in ["return 2", "report", "filler that"] {
            plain_grep += tokens(&grep(word));
            let out = call(dir.path(), json!({"query": "references", "symbol": word}))
                .await
                .unwrap();
            plain_tool += tokens(&out);
        }
    }
    println!("structural: codeq {with_tool}, grep+read {without}");
    println!("plain: grep {plain_grep}, codeq {plain_tool}");
    assert!(with_tool < without, "{with_tool} vs {without}");
    let spec = &CodeqTool::new(Workspace::new(Path::new(".")).unwrap(), None).specs()[0];
    assert!(
        spec.description.contains("prefer grep"),
        "{}",
        spec.description
    );
}
