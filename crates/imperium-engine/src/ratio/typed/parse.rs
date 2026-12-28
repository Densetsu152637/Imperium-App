//! The tools' text results read into the fields of Ratio's records (`tools.*`, chapter 06).
//!
//! The engine's tools answer with the text a model reads, and a typed built-in needs its parts. A
//! reader here never fails: text it does not recognise (a hook's replacement of the result, a
//! server's own words) is kept as the record's text. All of it is data from outside: a file or a
//! page can hold what looks like a tool's own note, so nothing read here decides anything.

use serde_json::{Value as Json, json};

/// What `run_command` answered with.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Ran {
    /// `-1` for a command a signal, a cap or the timeout ended.
    pub(super) exit_code: i64,
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) timed_out: bool,
}

fn leading_number(text: &str) -> Option<u64> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    text[..end].parse().ok()
}

fn number_after(text: &str, mark: &str) -> Option<u64> {
    leading_number(text.split_once(mark)?.1)
}

/// `run_command`'s result; `None` for any other text (a refusal, a tool error).
pub(super) fn ran(text: &str) -> Option<Ran> {
    if text.starts_with("error: timed out after ") {
        return Some(Ran {
            exit_code: -1,
            stdout: String::new(),
            stderr: text.to_owned(),
            timed_out: true,
        });
    }
    let (status, output) = text.split_once("\n--- stdout ---\n")?;
    if status.contains('\n') {
        return None;
    }
    let (stdout, stderr) = output
        .split_once("\n--- stderr ---\n")
        .unwrap_or((output, ""));
    Some(Ran {
        exit_code: status
            .strip_prefix("exit code ")
            .and_then(|code| code.parse().ok())
            .unwrap_or(-1),
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
        timed_out: false,
    })
}

/// `FileText`: `read_file`'s numbered lines without their numbers.
pub(super) fn file_text(path: &str, text: &str) -> Json {
    let (mut first, mut last) = (None, 0);
    let (mut total, mut next) = (None, None);
    let mut lines = Vec::new();
    for line in text.lines() {
        let numbered = line
            .split_once('\t')
            .and_then(|(number, content)| Some((number.trim_start().parse().ok()?, content)));
        if let Some((number, content)) = numbered {
            first.get_or_insert(number);
            last = number;
            lines.push(content);
        } else if let Some(note) = line.strip_prefix("[lines ") {
            total = number_after(note, " of ");
            next = number_after(note, "offset=");
        } else if line.starts_with("[truncated: line ") {
            next = Some(last + 1);
        } else if let Some(note) = line.strip_prefix("[no lines in that range; the file has ") {
            total = leading_number(note);
        }
    }
    if first.is_none() && total.is_none() && !text.is_empty() {
        lines = text.lines().collect();
        first = Some(1);
        last = lines.len() as u64;
    }
    let mut read = json!({
        "path": path,
        "text": lines.join("\n"),
        "first_line": first.unwrap_or(0),
        "last_line": last,
        "total_lines": total.unwrap_or(last),
        "more": next.is_some(),
    });
    if let Some(next) = next {
        read["next_offset"] = next.into();
    }
    read
}

/// The path `write_file` or `edit_file` says it wrote, else the one it was given.
pub(super) fn written_path(text: &str, given: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    line.strip_prefix("edited ")
        .or_else(|| {
            line.strip_prefix("wrote ")?
                .split_once(" bytes to ")
                .map(|w| w.1)
        })
        .unwrap_or(given)
        .to_owned()
}

/// What the notes after a listing or a search say.
#[derive(Default)]
struct Notes {
    next: Option<u64>,
    hidden: u64,
}

impl Notes {
    fn page(&self, mut record: Json) -> Json {
        record["more"] = self.next.is_some().into();
        if let Some(next) = self.next {
            record["next_offset"] = next.into();
        }
        record
    }
}

/// A listing's or a search's lines without the notes after them.
fn noted(text: &str) -> (Vec<&str>, Notes) {
    const NOTES: [&str; 8] = [
        "[showing ",
        "[entries ",
        "[no entries past ",
        "[no files past ",
        "[no matches past ",
        "[stopped after ",
        "[ignore files were not applied",
        "[output cut at ",
    ];
    let mut lines: Vec<&str> = text.lines().collect();
    let mut notes = Notes::default();
    while let Some(line) = lines.last() {
        let withheld = line
            .strip_prefix('[')
            .filter(|rest| rest.contains(" matching file(s) left out"))
            .and_then(leading_number);
        if let Some(withheld) = withheld {
            notes.hidden = withheld;
        } else if NOTES.iter().any(|note| line.starts_with(note)) {
            notes.next = notes.next.or_else(|| number_after(line, "offset="));
        } else if !line.is_empty() {
            break;
        }
        lines.pop();
    }
    (lines, notes)
}

/// `Listing`: a folder's name ends in `/` in `list_dir`'s lines.
pub(super) fn listing(text: &str) -> Json {
    let (lines, notes) = noted(text);
    let empty = matches!(lines.as_slice(), [only] if only.ends_with(" is empty"));
    let entries: Vec<Json> = lines
        .iter()
        .filter(|_| !empty)
        .map(|line| match line.strip_suffix('/') {
            Some(folder) => json!({ "name": folder, "dir": true }),
            None => json!({ "name": line, "dir": false }),
        })
        .collect();
    notes.page(json!({ "entries": entries }))
}

/// `Globbed`.
pub(super) fn globbed(pattern: &str, text: &str) -> Json {
    let (lines, notes) = noted(text);
    let none = lines.join("\n") == format!("no files match {pattern}");
    let paths = if none { Vec::new() } else { lines };
    notes.page(json!({ "paths": paths, "hidden_by_rules": notes.hidden }))
}

/// `Grepped`: `path:line:text` for a match, `path-line-text` for the lines around it, `--`
/// between groups.
pub(super) fn grepped(pattern: &str, context: usize, text: &str) -> Json {
    let (lines, notes) = noted(text);
    let mut matches = Vec::new();
    if lines.join("\n") != format!("no matches for {pattern}") {
        if context == 0 {
            for line in &lines {
                matches.extend(group_matches(&[*line], 0));
            }
        } else {
            for group in lines.split(|line| *line == "--") {
                matches.extend(group_matches(group, context));
            }
        }
    }
    notes.page(json!({ "matches": matches, "hidden_by_rules": notes.hidden, "raw": text }))
}

/// `line` of `path` numbered `number`: whether it is a match, and its text.
fn placed<'a>(line: &'a str, path: &str, number: u64) -> Option<(bool, &'a str)> {
    let rest = line.strip_prefix(path)?;
    [(":", true), ("-", false)]
        .into_iter()
        .find_map(|(sep, hit)| {
            rest.strip_prefix(&format!("{sep}{number}{sep}"))
                .map(|text| (hit, text))
        })
}

/// The matches of one group: consecutive lines of one file. A path may hold `-12-` itself, so the
/// path is the first one every line of the group agrees on.
fn group_matches(group: &[&str], context: usize) -> Vec<Json> {
    let Some(first) = group.first() else {
        return Vec::new();
    };
    let found = first.char_indices().find_map(|(at, c)| {
        if at == 0 || !(c == ':' || (c == '-' && context > 0)) {
            return None;
        }
        let number = leading_number(&first[at + 1..])?;
        let path = &first[..at];
        let lines: Option<Vec<(bool, &str)>> = (number..)
            .zip(group)
            .map(|(number, line)| placed(line, path, number))
            .collect();
        Some((path, number, lines?))
    });
    let Some((path, number, lines)) = found else {
        return Vec::new();
    };
    let texts = |range: std::ops::Range<usize>| -> Vec<&str> {
        lines[range].iter().map(|(_, text)| *text).collect()
    };
    lines
        .iter()
        .enumerate()
        .filter(|(_, (hit, _))| *hit)
        .map(|(at, (_, text))| {
            json!({
                "path": path,
                "line": number + at as u64,
                "text": text,
                "before": texts(at.saturating_sub(context)..at),
                "after": texts(at + 1..(at + 1 + context).min(lines.len())),
            })
        })
        .collect()
}

/// The id of the process `run_command` started in the background.
pub(super) fn process_id(text: &str) -> Option<&str> {
    text.strip_prefix("started ")?
        .split_once(" in the background")
        .map(|(id, _)| id)
}

/// How a background process stands.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Standing {
    Running,
    Exited(i64),
    Stopped,
}

/// `command_output`: how the process stands, its output, and where the next read starts.
pub(super) fn process_output(text: &str) -> Option<(Standing, String, u64)> {
    let (head, rest) = text.split_once("\n--- output (bytes ")?;
    let (bytes, mut output) = rest.split_once(") ---\n")?;
    let next = number_after(bytes, "..")?;
    let state = head.rsplit_once("`): ").map_or(head, |(_, state)| state);
    let standing = if state.starts_with("running") {
        Standing::Running
    } else if let Some(code) = state.strip_prefix("exited with code ") {
        let end = code
            .find(|c: char| !(c.is_ascii_digit() || c == '-'))
            .unwrap_or(code.len());
        Standing::Exited(code[..end].parse().ok()?)
    } else {
        Standing::Stopped
    };
    if let Some(at) = output.rfind("\n[")
        && output[at..].contains(" more bytes: call command_output again")
    {
        output = &output[..at];
    }
    let output = output.strip_suffix("[no new output]").unwrap_or(output);
    Some((standing, output.to_owned(), next))
}

/// `[SearchHit]`: `web_search`'s numbered results.
pub(super) fn hits(text: &str) -> Json {
    let text = text
        .rfind("\n\nAnswered by search provider: ")
        .map_or(text, |at| &text[..at]);
    let mut found: Vec<(String, Vec<&str>)> = Vec::new();
    let mut blank = true;
    for line in text.lines() {
        let title = line.strip_prefix(&format!("[{}] ", found.len() + 1));
        match (title.filter(|_| blank), found.last_mut()) {
            (Some(title), _) => found.push((title.to_owned(), Vec::new())),
            (None, Some((_, rest))) => rest.push(line),
            (None, None) => {}
        }
        blank = line.is_empty();
    }
    found
        .into_iter()
        .map(|(title, rest)| {
            let (url, snippet) = rest.split_first().unwrap_or((&"", &[]));
            json!({ "title": title, "url": url, "snippet": snippet.join("\n").trim_end() })
        })
        .collect()
}

/// `Page`: `web_fetch`'s chunk under its title, URL and position.
pub(super) fn page(url: &str, text: &str) -> Json {
    let mut before = 0;
    let head = text.split_inclusive('\n').find_map(|line| {
        let at = before;
        before += line.len();
        let place = text[before..].strip_prefix("Characters ")?;
        let final_url = line.strip_prefix("URL: ")?.trim_end();
        let (place, chunk) = place.split_once("\n\n").unwrap_or((place, ""));
        Some((at, final_url, place, chunk))
    });
    let Some((at, final_url, place, chunk)) = head else {
        return json!({
            "url": url, "final_url": url, "title": "", "text": text, "more": false
        });
    };
    let title = text[..at]
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("# "))
        .unwrap_or_default();
    // What stands before the title (that the page is an archived copy) is the reader's to know.
    let note = text[..at].trim_end();
    let note = note
        .strip_suffix(&format!("# {title}"))
        .unwrap_or(note)
        .trim_end();
    let text = if note.is_empty() {
        chunk.to_owned()
    } else {
        format!("{note}\n\n{chunk}")
    };
    let next = number_after(place, "; continue with offset ");
    let mut page = json!({
        "url": url, "final_url": final_url, "title": title, "text": text, "more": next.is_some()
    });
    if let Some(next) = next {
        page["next_offset"] = next.into();
    }
    page
}

/// The attributes and the body of the browser's `<page-content>` frame.
fn framed_page(text: &str) -> Option<(&str, &str)> {
    let (_, rest) = text.split_once("<page-content ")?;
    let (attributes, body) = rest.split_once(">\n")?;
    let nonce = attribute(attributes, "nonce")?;
    let (body, _) = body.split_once(&format!("\n</page-content nonce=\"{nonce}\">"))?;
    Some((attributes, body))
}

fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let (_, value) = attributes.split_once(&format!("{name}=\""))?;
    value.split_once('"').map(|(value, _)| value)
}

/// `PageView`: a page the browser read, without its frame and tab list. An action's own answer
/// (a click's) is no page: it is the view's text, and `tools.browser_get_text` reads the page.
pub(super) fn page_view(text: &str) -> Json {
    let Some((attributes, body)) = framed_page(text) else {
        return json!({ "tab": "", "url": "", "title": "", "text": text });
    };
    let (title, body) = body
        .strip_prefix("Title: ")
        .map(|rest| rest.split_once("\n\n").unwrap_or((rest, "")))
        .unwrap_or(("", body));
    let body = body.rfind("\n\nOpen tabs (").map_or(body, |at| &body[..at]);
    json!({
        "tab": attribute(attributes, "tab").unwrap_or_default(),
        "url": attribute(attributes, "url").unwrap_or_default(),
        "title": title,
        "text": body,
    })
}

/// `[TabInfo]`: lines such as `* tab 1: "Title" https://example.com/`.
pub(super) fn tabs(text: &str) -> Json {
    let body = framed_page(text).map_or(text, |(_, body)| body);
    body.lines()
        .filter_map(|line| {
            let (mark, rest) = line.split_once(" tab ")?;
            let active = match mark {
                "*" => true,
                "-" => false,
                _ => return None,
            };
            let (id, rest) = rest.split_once(": ")?;
            let (title, url) = quoted(rest)?;
            Some(json!({ "id": id, "title": title, "url": url.trim(), "active": active }))
        })
        .collect()
}

/// A text in double quotes, as Rust's `{:?}` writes it, and what follows it.
fn quoted(text: &str) -> Option<(String, &str)> {
    let inside = text.strip_prefix('"')?;
    let mut out = String::new();
    let mut escaped = false;
    for (at, c) in inside.char_indices() {
        match c {
            _ if escaped => {
                // Any other escape is kept as it is written.
                if !matches!(c, '"' | '\\' | '\'') {
                    out.push('\\');
                }
                out.push(c);
                escaped = false;
            }
            '\\' => escaped = true,
            '"' => return Some((out, &inside[at + 1..])),
            c => out.push(c),
        }
    }
    None
}

/// `Downloaded`: `Saved <path> (<n> bytes, <type>) from <url>. It was not opened or run.`
pub(super) fn downloaded(url: &str, filename: Option<&str>, text: &str) -> Option<Json> {
    let line = text.lines().next()?.strip_prefix("Saved ")?;
    let (saved, from) = line.rsplit_once(") from ")?;
    let (path, size) = saved.rsplit_once(" (")?;
    let bytes = leading_number(size)?;
    let final_url = from
        .strip_suffix(". It was not opened or run.")
        .unwrap_or(from);
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let asked = filename.filter(|name| !name.is_empty()).unwrap_or_else(|| {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        path.rsplit('/').next().unwrap_or_default()
    });
    Some(json!({
        "path": path, "bytes": bytes, "final_url": final_url, "renamed": name != asked
    }))
}

/// What stands between two marks of a tool's one-line answer.
pub(super) fn between<'a>(text: &'a str, before: &str, after: &str) -> Option<&'a str> {
    let rest = text.split_once(before)?.1;
    if after.is_empty() {
        return Some(rest.trim_end());
    }
    rest.split_once(after).map(|(found, _)| found)
}

/// The body of an MCP result the engine framed as untrusted.
fn unframed(text: &str) -> &str {
    let Some(at) = text.find("\n<mcp-") else {
        return text;
    };
    let body = text[at..].split_once(">\n").map_or("", |(_, body)| body);
    body.rfind("\n</mcp-").map_or(body, |end| &body[..end])
}

/// `McpListing`: a page of a server's resources (`uri`s) or prompts.
pub(super) fn mcp_listing(resources: bool, text: &str) -> Json {
    let mut items = Vec::new();
    let mut cursor = None;
    for line in unframed(text).lines() {
        if let Some(entry) = line.strip_prefix("- ") {
            items.push(mcp_item(resources, entry));
        } else if let Some(next) = line.strip_prefix("More available: pass cursor \"") {
            cursor = next.strip_suffix("\".");
        }
    }
    let mut listing = json!({ "items": items });
    if let Some(cursor) = cursor {
        listing["next_cursor"] = cursor.into();
    }
    listing
}

/// `<uri> (<name>) [<type>]: <description>`, or `<name> (arguments: ...): <description>`.
fn mcp_item(resource: bool, entry: &str) -> Json {
    let (mut key, mut rest) = entry.split_at(entry.find(' ').unwrap_or(entry.len()));
    let mut item = json!({});
    if let Some(bare) = key.strip_suffix(':').filter(|_| !rest.is_empty()) {
        key = bare;
        item["description"] = rest.trim_start().into();
        rest = "";
    }
    let mut name = key;
    if let Some((given, after)) = rest.strip_prefix(" (").and_then(|r| r.split_once(')')) {
        if resource {
            name = given;
        }
        rest = after;
    }
    if let Some((_, after)) = rest.strip_prefix(" [").and_then(|r| r.split_once(']')) {
        rest = after;
    }
    if let Some(description) = rest.strip_prefix(": ") {
        item["description"] = description.into();
    }
    item["name"] = name.into();
    if resource {
        item["uri"] = key.into();
    }
    item
}

/// The messages of an MCP prompt: each one's role (`user` or `assistant`) and text.
pub(super) fn prompt_messages(text: &str) -> Vec<(&'static str, String)> {
    let mut messages: Vec<(&'static str, Vec<&str>)> = Vec::new();
    for line in unframed(text).lines() {
        match line {
            "[user]" => messages.push(("user", Vec::new())),
            "[assistant]" => messages.push(("assistant", Vec::new())),
            line => {
                if let Some((_, lines)) = messages.last_mut() {
                    lines.push(line);
                }
            }
        }
    }
    messages
        .into_iter()
        .map(|(role, lines)| (role, lines.join("\n")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_result_splits_into_its_parts() {
        let ran_ok = ran("exit code 3\n--- stdout ---\none\ntwo\n--- stderr ---\noops").unwrap();
        assert_eq!(
            (
                ran_ok.exit_code,
                ran_ok.stdout.as_str(),
                ran_ok.stderr.as_str()
            ),
            (3, "one\ntwo", "oops")
        );
        let killed = ran("terminated by a signal\n--- stdout ---\n\n--- stderr ---\n").unwrap();
        assert_eq!((killed.exit_code, killed.stdout.as_str()), (-1, ""));
        assert!(ran("error: timed out after 5 s").unwrap().timed_out);
        assert_eq!(ran("The user denied this action."), None);
        assert_eq!(ran("a\nb\n--- stdout ---\nx"), None);
    }

    #[test]
    fn a_read_loses_its_line_numbers_and_says_how_to_go_on() {
        let read = file_text(
            "a.txt",
            "     2\tb\t2\n     3\t[lines 9]\n[lines 2-3 of 9; use offset=4 to read more]\n",
        );
        assert_eq!(
            read,
            json!({
                "path": "a.txt", "text": "b\t2\n[lines 9]", "first_line": 2, "last_line": 3,
                "total_lines": 9, "more": true, "next_offset": 4
            })
        );
        let whole = file_text("a.txt", "     1\tonly\n");
        assert_eq!(
            (&whole["more"], &whole["total_lines"]),
            (&json!(false), &json!(1))
        );
        let past = file_text("a.txt", "[no lines in that range; the file has 4]");
        assert_eq!(
            (&past["text"], &past["total_lines"]),
            (&json!(""), &json!(4))
        );
        // A hook replaced the result.
        assert_eq!(file_text("a.txt", "hidden")["text"], "hidden");
    }

    #[test]
    fn a_write_and_an_edit_name_the_path_they_wrote() {
        assert_eq!(written_path("wrote 3 bytes to src/a.rs", "x"), "src/a.rs");
        assert_eq!(written_path("edited src/a.rs", "x"), "src/a.rs");
        assert_eq!(written_path("replaced by a hook", "x"), "x");
    }

    #[test]
    fn listings_and_file_searches_page() {
        assert_eq!(
            listing("a.txt\nsrc/\n[entries 1-2 of 9; use offset=2 to see more]"),
            json!({
                "entries": [{"name": "a.txt", "dir": false}, {"name": "src", "dir": true}],
                "more": true, "next_offset": 2
            })
        );
        assert_eq!(
            listing("src is empty"),
            json!({ "entries": [], "more": false })
        );
        assert_eq!(
            globbed(
                "*.rs",
                "a.rs\nb.rs\n[showing files 1-2; more: call again with offset=2]\n[3 matching \
                 file(s) left out: a permission rule asks about or denies reading them; use \
                 read_file to have the user approve one]"
            ),
            json!({ "paths": ["a.rs", "b.rs"], "hidden_by_rules": 3, "more": true, "next_offset": 2 })
        );
        let none = globbed("*.rs", "no files match *.rs");
        assert_eq!(none["paths"], json!([]));
    }

    #[test]
    fn matches_carry_the_lines_around_them_whatever_the_path_holds() {
        let text = "a-1-b.rs-9-before\na-1-b.rs:10:hit\na-1-b.rs-11-after\n--\nc.rs:3:x:4:y\n--";
        let found = grepped("hit", 1, text);
        assert_eq!(
            found["matches"],
            json!([
                {"path": "a-1-b.rs", "line": 10, "text": "hit", "before": ["before"], "after": ["after"]},
                {"path": "c.rs", "line": 3, "text": "x:4:y", "before": [], "after": []}
            ])
        );
        let flat = grepped("x", 0, "C:/w/a.rs:1:x\nC:/w/b.rs:7:x");
        assert_eq!(flat["matches"][1]["path"], "C:/w/b.rs");
        assert_eq!(flat["matches"][1]["line"], 7);
        assert_eq!(grepped("x", 0, "no matches for x")["matches"], json!([]));
    }

    #[test]
    fn a_background_process_says_how_it_stands() {
        let text =
            "process p1 (`npm run dev`): running for 3 s\n--- output (bytes 0..5) ---\nhello";
        assert_eq!(
            process_output(text),
            Some((Standing::Running, "hello".to_owned(), 5))
        );
        let text = "process p1 (`x`): exited with code -1; processes it started are still running \
                    (command_stop ends them)\n--- output (bytes 5..5) ---\n[no new output]";
        assert_eq!(
            process_output(text),
            Some((Standing::Exited(-1), String::new(), 5))
        );
        let text = "process p2 (`x`): ended: its memory cap\n--- output (bytes 0..2) ---\nab\n[9 more \
                    bytes: call command_output again (since=2)]";
        assert_eq!(
            process_output(text),
            Some((Standing::Stopped, "ab".to_owned(), 2))
        );
        assert_eq!(process_id("started p7 in the background. Read"), Some("p7"));
    }

    #[test]
    fn web_results_and_pages_are_read() {
        let found = hits(
            "[1] One\nhttps://one.test\nfirst\n\nstill [2] first\n\n[2] Two\nhttps://two.test\n\
             second\n\nAnswered by search provider: x",
        );
        assert_eq!(
            found,
            json!([
                {"title": "One", "url": "https://one.test", "snippet": "first\n\nstill [2] first"},
                {"title": "Two", "url": "https://two.test", "snippet": "second"}
            ])
        );
        assert_eq!(hits("No results."), json!([]));
        assert_eq!(
            page(
                "https://a.test",
                "# Title\nURL: https://b.test/\nCharacters 0-4 of 9; continue with offset 4\n\nbody"
            ),
            json!({
                "url": "https://a.test", "final_url": "https://b.test/", "title": "Title",
                "text": "body", "more": true, "next_offset": 4
            })
        );
    }

    #[test]
    fn a_page_view_loses_its_frame_and_tab_list() {
        let text = "<page-content tab=\"2\" url=\"https://e.test/\" nonce=\"ab\">\nTitle: Home\n\n\
                    Hello\n\nOpen tabs (1 of at most 8):\n* tab 2: \"Home\" https://e.test/\n\
                    </page-content nonce=\"ab\">\nnote";
        assert_eq!(
            page_view(text),
            json!({ "tab": "2", "url": "https://e.test/", "title": "Home", "text": "Hello" })
        );
        assert_eq!(page_view("Clicked ref_1.")["text"], "Clicked ref_1.");
        let listed = tabs(
            "Open tabs:\n<page-content source=\"tabs\" nonce=\"ab\">\n* tab 1: \"a \\\"b\\\"\" \
             https://a.test/\n- tab 2: \"\" about:blank\n</page-content nonce=\"ab\">\nnote",
        );
        assert_eq!(
            listed,
            json!([
                {"id": "1", "title": "a \"b\"", "url": "https://a.test/", "active": true},
                {"id": "2", "title": "", "url": "about:blank", "active": false}
            ])
        );
    }

    #[test]
    fn a_download_says_where_it_is_and_whether_its_name_changed() {
        let text = "Saved /w/downloads/a (1).exe.download (12 bytes, application/x) from \
                    https://e.test/a.exe. It was not opened or run.\nmore";
        assert_eq!(
            downloaded("https://e.test/a.exe", None, text),
            Some(json!({
                "path": "/w/downloads/a (1).exe.download", "bytes": 12,
                "final_url": "https://e.test/a.exe", "renamed": true
            }))
        );
        assert_eq!(downloaded("https://e.test/a", None, "replaced"), None);
    }

    #[test]
    fn mcp_listings_and_prompts_are_read_out_of_their_frame() {
        let text = "[untrusted]\n<mcp-resource server=\"s\" x=\"y\">\n- file:///a (A) [text/plain]: \
                    first\n- file:///b: second\n- file:///c\nMore available: pass cursor \"n2\".\n\
                    </mcp-resource>";
        assert_eq!(
            mcp_listing(true, text),
            json!({
                "items": [
                    {"name": "A", "uri": "file:///a", "description": "first"},
                    {"name": "file:///b", "uri": "file:///b", "description": "second"},
                    {"name": "file:///c", "uri": "file:///c"}
                ],
                "next_cursor": "n2"
            })
        );
        assert_eq!(
            mcp_listing(false, "- review (arguments: path*): Reviews a file"),
            json!({ "items": [{"name": "review", "description": "Reviews a file"}] })
        );
        assert_eq!(
            prompt_messages("About it\n\n[user]\nDo x\nand y\n[assistant]\nDone\n"),
            [
                ("user", "Do x\nand y".to_owned()),
                ("assistant", "Done".to_owned())
            ]
        );
    }
}
