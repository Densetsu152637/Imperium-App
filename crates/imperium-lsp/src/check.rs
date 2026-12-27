//! Built-in checks of a text (66/E10a): JSON, JSON with comments, TOML and bundled JSON schemas.
//! Nothing is started and nothing is read: a schema is chosen by the file's name alone, and no
//! `$schema` or `$ref` is ever fetched. Lines and columns count from 0, columns in UTF-16 units.

use std::error::Error;

use jsonschema::{Retrieve, Uri};
use serde_json::Value;

/// The largest text that is checked.
pub const MAX_CHECK_BYTES: usize = 4 * 1024 * 1024;
const MAX_FINDINGS: usize = 100;
const MAX_MESSAGE_CHARS: usize = 500;

const PACKAGE_SCHEMA: &str = include_str!("../schemas/package.schema.json");

/// One thing found in the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub line: u64,
    pub column: u64,
    pub end_line: u64,
    pub end_column: u64,
    pub message: String,
    /// `json`, `toml` or `schema`.
    pub source: &'static str,
}

/// Why a text was not checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLarge;

/// Checks `text` as the kind of file `path` names. Other kinds have no built-in check.
pub fn check(path: &str, text: &str) -> Result<Vec<Finding>, TooLarge> {
    if text.len() > MAX_CHECK_BYTES {
        return Err(TooLarge);
    }
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
    let commented = name.ends_with(".jsonc")
        || (name.ends_with(".json")
            && (name.starts_with("tsconfig")
                || name.starts_with("jsconfig")
                || folder.rsplit('/').next() == Some(".vscode")));
    if commented || name.ends_with(".json") {
        let plain = commented.then(|| strip_comments(text));
        let plain = plain.as_deref().unwrap_or(text);
        return Ok(match serde_json::from_str::<Value>(plain) {
            Err(error) => {
                let at = byte_at(plain, error.line(), error.column());
                let said = error.to_string();
                let said = said.split(" at line ").next().unwrap_or_default();
                vec![finding(text, at, at + 1, said, "json")]
            }
            Ok(value) if name == "package.json" => {
                let schema = serde_json::from_str(PACKAGE_SCHEMA).unwrap_or(Value::Bool(true));
                against(&schema, &value, text, Refuse)
            }
            Ok(_) => Vec::new(),
        });
    }
    if name.ends_with(".toml") {
        return Ok(match toml::from_str::<toml::Table>(text) {
            Ok(_) => Vec::new(),
            Err(error) => {
                let span = error.span().unwrap_or(0..0);
                vec![finding(text, span.start, span.end, error.message(), "toml")]
            }
        });
    }
    Ok(Vec::new())
}

/// Refuses every reference outside the schema itself.
struct Refuse;

impl Retrieve for Refuse {
    fn retrieve(&self, _: &Uri<String>) -> Result<Value, Box<dyn Error + Send + Sync>> {
        Err("a schema reference outside the bundled schema is not followed".into())
    }
}

fn against(
    schema: &Value,
    value: &Value,
    text: &str,
    retriever: impl Retrieve + 'static,
) -> Vec<Finding> {
    let Ok(validator) = jsonschema::options()
        .with_retriever(retriever)
        .build(schema)
    else {
        return Vec::new();
    };
    validator
        .iter_errors(value)
        .take(MAX_FINDINGS)
        .map(|error| {
            let pointer = error.instance_path().to_string();
            let at = locate(text, &pointer);
            let said = format!("{pointer}: {error}");
            finding(text, at, at + 1, &said, "schema")
        })
        .collect()
}

fn finding(text: &str, start: usize, end: usize, said: &str, source: &'static str) -> Finding {
    let (line, column) = position(text, start);
    let (end_line, end_column) = position(text, end.max(start));
    Finding {
        line,
        column,
        end_line,
        end_column,
        message: said.chars().take(MAX_MESSAGE_CHARS).collect(),
        source,
    }
}

fn position(text: &str, mut at: usize) -> (u64, u64) {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let before = &text[..at];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    (line as u64, before[start..].encode_utf16().count() as u64)
}

/// The byte offset of serde_json's line and column, both from 1.
fn byte_at(text: &str, line: usize, column: usize) -> usize {
    let start: usize = text
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(str::len)
        .sum();
    (start + column.saturating_sub(1)).min(text.len())
}

/// Replaces comments and trailing commas with spaces, so that positions stay where they were.
fn strip_comments(text: &str) -> String {
    let mut out = text.as_bytes().to_vec();
    let bytes = text.as_bytes();
    let blank = |out: &mut Vec<u8>, range: std::ops::Range<usize>| {
        for byte in &mut out[range] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let (mut i, mut comma) = (0, None);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = string_end(bytes, i);
                comma = None;
                continue;
            }
            b'/' if matches!(bytes.get(i + 1), Some(b'/' | b'*')) => {
                let end = if bytes[i + 1] == b'/' {
                    text[i..].find('\n').map_or(bytes.len(), |n| i + n)
                } else {
                    // An unclosed comment is left for the parser to report.
                    match text[i + 2..].find("*/") {
                        Some(n) => i + n + 4,
                        None => break,
                    }
                };
                blank(&mut out, i..end);
                i = end;
                continue;
            }
            b',' => comma = Some(i),
            b'}' | b']' => {
                if let Some(at) = comma.take() {
                    out[at] = b' ';
                }
            }
            byte if !byte.is_ascii_whitespace() => comma = None,
            _ => {}
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// The index after the string that opens at `at`.
fn string_end(bytes: &[u8], at: usize) -> usize {
    let mut i = at + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Where the value a JSON pointer names starts, in a text known to be valid JSON.
fn locate(text: &str, pointer: &str) -> usize {
    let bytes = text.as_bytes();
    let skip = |mut i: usize| {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\n' | b'\r' | b'\t' | b',' | b':') {
            i += 1;
        }
        i
    };
    // The index after the value that starts at `i`.
    let past = |mut i: usize| {
        let mut depth = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    i = string_end(bytes, i);
                    if depth == 0 {
                        return i;
                    }
                    continue;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' if depth <= 1 => return i + usize::from(depth == 1),
                b'}' | b']' => depth -= 1,
                b',' if depth == 0 => return i,
                _ => {}
            }
            i += 1;
        }
        i
    };
    let mut at = skip(0);
    'segments: for segment in pointer.split('/').skip(1) {
        let segment = segment.replace("~1", "/").replace("~0", "~");
        let object = bytes.get(at) == Some(&b'{');
        let mut i = skip(at + 1);
        let mut index = 0usize;
        while i < bytes.len() && !matches!(bytes[i], b'}' | b']') {
            let mut value = i;
            let found = if object {
                let end = string_end(bytes, i);
                value = skip(end);
                serde_json::from_str::<String>(&text[i..end]).is_ok_and(|key| key == segment)
            } else {
                segment == index.to_string()
            };
            if found {
                at = value;
                continue 'segments;
            }
            index += 1;
            i = skip(past(value));
        }
        break;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trailing_comma_reports_its_line_and_column() {
        let found = check("a.json", "{\"a\": 1,\n}").unwrap();
        assert_eq!((found[0].line, found[0].column), (1, 0));
    }

    #[test]
    fn jsonc_accepts_comments_and_keeps_strings() {
        let text = "// c\n{ /* d */ \"u\": \"http://x/*\", }\n";
        assert_eq!(check("tsconfig.json", text).unwrap(), Vec::new());
        assert_eq!(check("a.jsonc", text).unwrap(), Vec::new());
        assert_eq!(check("a.json", text).unwrap().len(), 1);
    }

    #[test]
    fn a_duplicate_toml_key_is_reported() {
        let found = check("Cargo.toml", "a = 1\na = 2\n").unwrap();
        assert_eq!(found[0].line, 1);
    }

    #[test]
    fn a_number_as_package_name_fails_the_schema() {
        let found = check("x/package.json", "{\n  \"name\": 3\n}").unwrap();
        assert_eq!((found[0].line, found[0].column), (1, 10));
        assert_eq!(found[0].source, "schema");
    }

    #[test]
    fn a_documents_schema_and_outside_refs_are_never_followed() {
        struct Fail;
        impl Retrieve for Fail {
            fn retrieve(&self, uri: &Uri<String>) -> Result<Value, Box<dyn Error + Send + Sync>> {
                panic!("fetched {uri}")
            }
        }
        let text = "{\"$schema\": \"https://example.invalid/x.json\", \"name\": \"a\"}";
        let value: Value = serde_json::from_str(text).unwrap();
        let schema = serde_json::from_str(PACKAGE_SCHEMA).unwrap();
        assert_eq!(against(&schema, &value, text, Fail), Vec::new());
        // A schema that does reach outside is not built with this crate's retriever.
        for outside in ["https://example.invalid/y.json", "file:///etc/passwd"] {
            let schema = serde_json::json!({ "$ref": outside });
            assert_eq!(against(&schema, &value, text, Refuse), Vec::new());
        }
    }

    #[test]
    fn over_four_mib_is_refused_and_a_valid_file_is_quiet() {
        let big = " ".repeat(MAX_CHECK_BYTES + 1);
        assert_eq!(check("a.json", &big), Err(TooLarge));
        assert_eq!(
            check("package.json", "{\"name\": \"a\"}").unwrap(),
            Vec::new()
        );
        assert_eq!(check("a.rs", "{").unwrap(), Vec::new());
    }
}
