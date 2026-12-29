//! Splits a typed message into its requests: one per top-level point of a list of two or more,
//! else the whole message. Nothing inside a code block, a quote or a pasted block splits.

/// The most text around a list that is kept with each of its points.
const MAX_CONTEXT: usize = 4000;

/// Each request's words, with the text around the list it came from.
pub(super) fn split(message: &str) -> Vec<(String, Option<String>)> {
    let whole = message.trim();
    if whole.is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = message.lines().collect();
    let outside = outside_blocks(&lines);
    let top = lines
        .iter()
        .zip(&outside)
        .filter(|&(line, outside)| *outside && marked(line).is_some())
        .map(|(line, _)| indent(line))
        .min();
    // A list indented by four or more is a code block.
    let top = top.filter(|top| *top < 4);
    let is_point =
        |at: usize| outside[at] && Some(indent(lines[at])) == top && marked(lines[at]).is_some();
    if (0..lines.len()).filter(|at| is_point(*at)).count() < 2 {
        return sections(&lines, &outside).unwrap_or_else(|| vec![(whole.to_string(), None)]);
    }
    let top = top.unwrap_or_default();
    let mut points: Vec<String> = Vec::new();
    let mut around: Vec<&str> = Vec::new();
    let mut heading: Option<&str> = None;
    let mut at = 0;
    while at < lines.len() {
        if !is_point(at) {
            if outside[at] && is_heading(&lines, at, &is_point) {
                heading = Some(lines[at].trim());
            } else {
                around.push(lines[at]);
            }
            at += 1;
            continue;
        }
        let mut body = vec![marked(lines[at]).unwrap_or_default()];
        at += 1;
        while at < lines.len() && !is_point(at) {
            let line = lines[at];
            let goes_on = if line.trim().is_empty() {
                // A blank line ends the point unless what follows is still indented under it.
                lines[at..]
                    .iter()
                    .find(|line| !line.trim().is_empty())
                    .is_some_and(|line| indent(line) > top)
            } else {
                indent(line) > top
                    || (outside[at]
                        && !lines[at - 1].trim().is_empty()
                        && !is_heading(&lines, at, &is_point))
            };
            if !goes_on {
                break;
            }
            body.push(line);
            at += 1;
        }
        let body = body.join("\n").trim().to_string();
        if body.is_empty() {
            continue;
        }
        points.push(match heading {
            Some(heading) => format!("{heading}\n{body}"),
            None => body,
        });
    }
    with_context(points, &around)
}

fn explicit_hold(lower: &str) -> bool {
    lower.contains("no action needed")
        || lower.contains("hold off")
        || matches!(lower.trim(), "example:" | "examples:" | "for example:")
}

/// A negative instruction in the preamble or a label can apply to the entire list.
/// Within a point it can instead describe the requested behavior.
fn negative_instruction(lower: &str) -> bool {
    lower.split(['.', '!', '?', ';', ':', '—']).any(|part| {
        let sentence = part.trim_start();
        let instruction = sentence.strip_prefix("please ").unwrap_or(sentence);
        ["do not ", "don't ", "don’t ", "never "]
            .iter()
            .any(|&prefix| instruction.starts_with(prefix))
    })
}

/// Require an explicit list announcement before interpreting plain text as requests.
/// Keep the introduction as context, including any instructions about the whole list.
fn section_start(lines: &[&str], outside: &[bool]) -> Option<usize> {
    for (i, line) in lines.iter().enumerate() {
        if !outside[i] || marked(line).is_some() {
            return None;
        }
        let lower = line.trim_end().to_ascii_lowercase();
        if explicit_hold(&lower) || negative_instruction(&lower) || lower.contains("for example") {
            return None;
        }
        let noun = ["a few ", "some ", "several "]
            .iter()
            .find_map(|&prefix| lower.strip_prefix(prefix))
            .unwrap_or(&lower);
        if matches!(noun, "improvements:" | "changes:" | "requests:") {
            return (i + 1..lines.len()).find(|&j| !lines[j].trim().is_empty());
        }
    }
    None
}

fn section_title(line: &str) -> bool {
    let Some(title) = line.strip_suffix(':') else {
        return false;
    };
    title.starts_with(char::is_alphanumeric)
        && title.chars().count() <= 60
        && title.split_whitespace().count() <= 8
        && title
            .chars()
            .all(|c| c.is_alphanumeric() || " &/-".contains(c))
}

fn sections(lines: &[&str], outside: &[bool]) -> Option<Vec<(String, Option<String>)>> {
    let start = section_start(lines, outside)?;
    let mut content = (start..lines.len())
        .filter(|&i| !outside[i] || !lines[i].trim().is_empty())
        .peekable();
    let mut title = None;
    let mut count = 0;
    let mut points: Vec<String> = Vec::new();
    let mut populated = false;
    while let Some(i) = content.next() {
        let line = lines[i].trim_end();
        if outside[i] {
            let lower = line.to_ascii_lowercase();
            if explicit_hold(&lower) || (line.ends_with(':') && negative_instruction(&lower)) {
                return None;
            }
        }
        // A short issue label can introduce diagnostic examples even after a blank line.
        let introduces_example = content
            .peek()
            .is_some_and(|&next| outside[next] && is_example(lines[next].trim()));
        if outside[i] && section_title(line) && !introduces_example {
            if title.is_some() && !populated {
                return None;
            }
            title = Some(line);
            count += 1;
            populated = false;
        } else if !outside[i] || indent(line) > 0 || is_example(line) {
            if !populated {
                return None;
            }
            let point = points.last_mut()?;
            point.push('\n');
            point.push_str(lines[i]);
        } else {
            if marked(line).is_some() {
                return None;
            }
            points.push(format!("{}\n{line}", title?));
            populated = true;
        }
    }
    if count < 2 || !populated {
        return None;
    }
    Some(with_context(points, &lines[..start]))
}

fn is_example(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    (lower.starts_with("allow run ") && line.ends_with('?'))
        || (lower.starts_with("unpacking ") && lower.contains(": failed to unpack"))
}

fn with_context(points: Vec<String>, around: &[&str]) -> Vec<(String, Option<String>)> {
    let around = around.join("\n");
    let around = around.trim();
    let context = (!around.is_empty()).then(|| {
        let mut end = around.len().min(MAX_CONTEXT);
        while !around.is_char_boundary(end) {
            end -= 1;
        }
        around[..end].to_string()
    });
    points
        .into_iter()
        .map(|point| (point, context.clone()))
        .collect()
}

fn indent(line: &str) -> usize {
    line.chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// The text after a list marker (`-`, `*`, `+`, `1.`, `1)`), if the line starts with one.
fn marked(line: &str) -> Option<&str> {
    let line = line.trim_start();
    if let Some(rest) = ["- ", "* ", "+ "]
        .iter()
        .find_map(|marker| line.strip_prefix(marker))
    {
        return Some(rest.trim_start());
    }
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &line[digits..];
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some(rest.trim_start())
}

/// A `#` line, or a short line that names the list below it.
fn is_heading(lines: &[&str], at: usize, is_point: &dyn Fn(usize) -> bool) -> bool {
    let line = lines[at].trim();
    if line.is_empty() || marked(line).is_some() {
        return false;
    }
    if line.starts_with('#') {
        return true;
    }
    let next = (at + 1..lines.len()).find(|next| !lines[*next].trim().is_empty());
    next.is_some_and(is_point)
        && line.chars().count() <= 60
        && !line.ends_with(['.', '?', '!', ',', ';'])
}

/// Which lines lie outside code blocks, quotes and pasted blocks.
fn outside_blocks(lines: &[&str]) -> Vec<bool> {
    let mut outside = vec![true; lines.len()];
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at].trim_start();
        let close = if line.starts_with("```") {
            Some("```".to_string())
        } else if line.starts_with("~~~") {
            Some("~~~".to_string())
        } else {
            pasted_tag(line).map(|tag| format!("</{tag}>"))
        };
        // A block that is never closed hides nothing.
        let end = close.and_then(|close| {
            (at + 1..lines.len()).find(|end| lines[*end].trim_start().starts_with(&close))
        });
        if let Some(end) = end {
            outside[at..=end].fill(false);
            at = end + 1;
            continue;
        }
        if line.starts_with('>') {
            outside[at] = false;
        }
        at += 1;
    }
    outside
}

/// The name of a tag that opens pasted or attached text.
fn pasted_tag(line: &str) -> Option<&str> {
    let name = line.strip_prefix('<')?;
    let end = name.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))?;
    let name = &name[..end];
    ["pasted", "attach", "document"]
        .iter()
        .any(|kind| name.contains(kind))
        .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::split;

    fn words(message: &str) -> Vec<String> {
        split(message).into_iter().map(|(words, _)| words).collect()
    }

    #[test]
    fn each_message_splits_into_its_requests() {
        for (name, message, want) in [
            ("one sentence", "Fix the parser.", vec!["Fix the parser."]),
            (
                "a bulleted list",
                "- add a flag\n- write a test",
                vec!["add a flag", "write a test"],
            ),
            (
                "a numbered list",
                "1. add a flag\n2) write a test",
                vec!["add a flag", "write a test"],
            ),
            ("one point is no list", "- add a flag", vec!["- add a flag"]),
            (
                "a list in code",
                "Explain:\n```\n- a\n- b\n```",
                vec!["Explain:\n```\n- a\n- b\n```"],
            ),
            (
                "a quoted list",
                "Why?\n> - a\n> - b",
                vec!["Why?\n> - a\n> - b"],
            ),
            (
                "a pasted block",
                "Read this\n<pasted_content>\n- a\n- b\n</pasted_content>",
                vec!["Read this\n<pasted_content>\n- a\n- b\n</pasted_content>"],
            ),
            (
                "nested points and continuation lines",
                "- first\n  and more\n  - below\n- second\nstill second",
                vec!["first\n  and more\n  - below", "second\nstill second"],
            ),
            ("nothing", "  \n", vec![]),
        ] {
            assert_eq!(words(message), want, "{name}");
        }
    }

    #[test]
    fn plain_sections_keep_examples_with_the_issue_they_illustrate() {
        let introduction = "Check what has already been completed and finish the remaining work in this list:\n\n\
            Queue these tasks so they don’t get wasted. Apply them to the desktop app too.\n\n\
            A few improvements:";
        let message = format!(
            r"{introduction}

local models modal:

show the model size
download fails
unpacking C:\cache\model.zip: failed to unpack runtime.exe

settings modal:

I do not see the light blue palette in appearance
There should not be different options for dark and light palettes
there should be separate settings section for every installed runtime, for example llama.cpp and vllm. relavent settings can then move there
update channel exists twice in the same section

environment config modal:

cannot select a ratio profile or code mode

session:

got this errors for auto mode where it should automatically succeed:
Allow run node check.js?
Allow run node report.js?
The imperium-designated session working folder is for some reason outside of the sessions default working folder"
        );
        let items = split(&message);
        assert_eq!(
            items.iter().map(|item| item.0.as_str()).collect::<Vec<_>>(),
            [
                "local models modal:\nshow the model size",
                "local models modal:\ndownload fails\nunpacking C:\\cache\\model.zip: failed to unpack runtime.exe",
                "settings modal:\nI do not see the light blue palette in appearance",
                "settings modal:\nThere should not be different options for dark and light palettes",
                "settings modal:\nthere should be separate settings section for every installed runtime, for example llama.cpp and vllm. relavent settings can then move there",
                "settings modal:\nupdate channel exists twice in the same section",
                "environment config modal:\ncannot select a ratio profile or code mode",
                "session:\ngot this errors for auto mode where it should automatically succeed:\nAllow run node check.js?\nAllow run node report.js?",
                "session:\nThe imperium-designated session working folder is for some reason outside of the sessions default working folder",
            ]
        );
        assert!(
            items
                .iter()
                .all(|item| item.1.as_deref() == Some(introduction))
        );
    }

    #[test]
    fn negative_ui_requests_remain_independent_points() {
        assert_eq!(
            words("Changes:\nModels:\nDo not show duplicate downloads\nSession:\nSave drafts"),
            [
                "Models:\nDo not show duplicate downloads",
                "Session:\nSave drafts"
            ]
        );
    }

    #[test]
    fn plain_sections_need_an_actionable_announcement() {
        let list = "Models:\nshow sizes\n\nSession:\ncopy text";
        for lead in [
            "",
            "No action needed.\nChanges:\n",
            "Do not implement these.\nChanges:\n",
            "Don't implement these.\nChanges:\n",
            "Please don’t implement these.\nChanges:\n",
            "Please hold off on these.\nSome requests:\n",
            "Examples:\n",
            "    Changes:\n",
        ] {
            let message = format!("{lead}{list}");
            assert_eq!(words(&message), [message.trim()]);
        }
        for label in ["No action needed:", "Examples:", "Do not implement these:"] {
            let message =
                format!("Changes:\n{list}\n\n{label}\nAllow run node test.js?\nrestore draft");
            assert_eq!(words(&message), [message]);
        }
        let log = "Expected:\nfirst line\nsecond line\n\nActual:\nerror\ntrace";
        assert_eq!(words(log), [log]);
        for lead in ["Changes:", "Some requests:", "SEVERAL IMPROVEMENTS:"] {
            let message = format!(
                "{lead}\n\n{list}\n\nAuto mode errors:\n\nAllow run node test.js?\nAllow run node check.js?\nrestore draft"
            );
            assert_eq!(
                words(&message),
                [
                    "Models:\nshow sizes",
                    "Session:\ncopy text",
                    "Session:\nAuto mode errors:\nAllow run node test.js?\nAllow run node check.js?",
                    "Session:\nrestore draft",
                ]
            );
        }
    }

    #[test]
    fn plain_sections_ignore_wrapped_prose_and_protected_text() {
        for message in [
            "Please check:\nthis long description\nthat wraps to another line.",
            "Requests:\nModels:\nshow size\n\n~~~\nSession:\ncopy\npaste\n~~~",
            "Requests:\nModels:\nshow size\n\n> Session:\n> copy\n> paste",
            "Requests:\nModels:\nshow size\n\n<pasted_content>\nSession:\ncopy\npaste\n</pasted_content>",
            "Requests:\nModels:\nshow size\n\n    Session:\n    copy\n    paste",
        ] {
            assert_eq!(words(message), [message]);
        }
        assert_eq!(
            words("Requests:\nModels:\nsize\n  in GB\n\nSession:\ncopy\n> example\npaste"),
            [
                "Models:\nsize\n  in GB",
                "Session:\ncopy\n> example",
                "Session:\npaste"
            ]
        );
    }

    #[test]
    fn a_long_list_under_headings_makes_one_request_per_point() {
        let message = "Here is what I noticed today.\n\n\
            ## Window\n- q117 size is lost\n- q118 the title is cut\n  - also when narrow\n\
            - q119 no focus ring\n- q120 slow start\n- q121 wrong icon\n- q122 flicker\n\
            - q123 tabs jump\n\n\
            ## Chat\n1. q124 scroll sticks\n2. q125 copy misses code\n3. q126 long names\n\
            4. q127 no retry\n5. q128 stale count\n6. q129 lost draft\n7. q130 double send\n\n\
            Models:\n- q131 download stalls\n- q132 size unknown\n- q133 no pause\n\
            - q134 wrong device\n- q135 no search\n- q136 order\n- q137 duplicates\n\
            - q138 keep it quiet\n\nThank you";
        let items = split(message);
        assert_eq!(items.len(), 22);
        for (at, (words, context)) in items.iter().enumerate() {
            assert!(words.contains(&format!("q{}", 117 + at)), "{words}");
            let context = context.as_deref().unwrap_or_default();
            assert!(context.starts_with("Here is what I noticed today."));
            assert!(context.ends_with("Thank you"));
        }
        assert_eq!(items[0].0, "## Window\nq117 size is lost");
        assert_eq!(
            items[1].0,
            "## Window\nq118 the title is cut\n  - also when narrow"
        );
        assert_eq!(items[7].0, "## Chat\nq124 scroll sticks");
        assert_eq!(items[14].0, "Models:\nq131 download stalls");
    }
}
