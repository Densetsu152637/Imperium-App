//! Markdown helpers: links, heading sections and their anchors, and the terms used to match a
//! request against triggers.

use std::collections::BTreeSet;

/// A Markdown link on a line, with the text before it since the previous link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    /// The words leading up to the link (`Incorrect behavior or incidents:`).
    pub lead: String,
    pub text: String,
    pub target: String,
    target_range: std::ops::Range<usize>,
}

/// Inline `[text](target)` links in `line`. Images and links without a target are skipped.
pub(crate) fn links(line: &str) -> Vec<Link> {
    let mut found = Vec::new();
    let mut lead_start = 0;
    let code = code_spans(line);
    let mut cursor = 0;
    while let Some(open) = line[cursor..].find('[') {
        let open = cursor + open;
        if let Some(span) = code.iter().find(|span| span.contains(&open)) {
            cursor = span.end;
            continue;
        }
        let label_start = open + 1;
        let mut closes = line[label_start..].match_indices("](");
        let Some((close, _)) = closes.find(|&(offset, _)| {
            let at = label_start + offset;
            !code.iter().any(|span| span.contains(&at))
        }) else {
            break;
        };
        let label_end = label_start + close;
        let target_start = label_end + 2;
        let Some(end) = line[target_start..].find(')') else {
            break;
        };
        let target_end = target_start + end;
        let is_image = open > 0 && line.as_bytes()[open - 1] == b'!';
        if !is_image {
            found.push(Link {
                lead: line[lead_start..open].to_string(),
                text: line[label_start..label_end].to_string(),
                target: line[target_start..target_end].trim().to_string(),
                target_range: target_start..target_end,
            });
        }
        cursor = target_end + 1;
        lead_start = cursor;
    }
    found
}

/// GitHub's heading anchor: lowercase, spaces to hyphens, punctuation dropped.
pub(crate) fn anchor(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

/// A heading and its body, up to the next heading of the same or a higher level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Section {
    pub heading: String,
    pub anchor: String,
    pub level: usize,
    pub text: String,
}

/// The fenced code block the lines read so far are in, as CommonMark reads fences: it opens
/// on three or more backticks or tildes, and only a bare run of the same character, at least as
/// long, closes it.
#[derive(Default)]
struct Fences(Option<(char, usize)>);

impl Fences {
    /// Takes the next line: whether it opens, closes or is inside a fenced block.
    fn code(&mut self, line: &str) -> bool {
        let line = line.trim_start();
        let run = line
            .chars()
            .next()
            .filter(|c| matches!(c, '`' | '~'))
            .map(|marker| (marker, line.chars().take_while(|&c| c == marker).count()))
            .filter(|&(_, length)| length >= 3);
        match (self.0, run) {
            // A backtick in a backtick fence's info string makes it a code span, not a fence.
            (None, Some((marker, length))) if marker == '~' || !line[length..].contains('`') => {
                self.0 = Some((marker, length));
                true
            }
            (None, _) => false,
            (Some((opening, least)), Some((marker, length)))
                if marker == opening && length >= least && line[length..].trim().is_empty() =>
            {
                self.0 = None;
                true
            }
            (Some(_), _) => true,
        }
    }
}

/// Applies `edit` to the text outside fenced code and code spans, which stay as written.
pub(crate) fn map_prose(document: &str, edit: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(document.len());
    let mut fences = Fences::default();
    for line in document.split_inclusive('\n') {
        if fences.code(line) {
            out.push_str(line);
            continue;
        }
        let mut start = 0;
        for span in code_spans(line) {
            out.push_str(&edit(&line[start..span.start]));
            out.push_str(&line[span.clone()]);
            start = span.end;
        }
        out.push_str(&edit(&line[start..]));
    }
    out
}

/// Where each heading section of a document's lines starts and ends: `(start, end, level,
/// heading)`, `end` exclusive (fenced code is not mistaken for headings).
fn spans(lines: &[&str]) -> Vec<(usize, usize, usize, String)> {
    let mut headings = Vec::new();
    let mut fences = Fences::default();
    for (index, line) in lines.iter().enumerate() {
        if fences.code(line) {
            continue;
        }
        let level = line.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&level) && line.as_bytes().get(level) == Some(&b' ') {
            headings.push((index, level, line[level + 1..].trim().to_string()));
        }
    }
    headings
        .iter()
        .enumerate()
        .map(|(i, (start, level, heading))| {
            let end = headings[i + 1..]
                .iter()
                .find(|(_, other, _)| other <= level)
                .map_or(lines.len(), |(index, _, _)| *index);
            (*start, end, *level, heading.clone())
        })
        .collect()
}

/// Every heading section of a document (fenced code is not mistaken for headings).
pub(crate) fn sections(document: &str) -> Vec<Section> {
    let lines: Vec<&str> = document.lines().collect();
    spans(&lines)
        .into_iter()
        .map(|(start, end, level, heading)| Section {
            anchor: anchor(&heading),
            heading,
            level,
            text: lines[start..end].join("\n"),
        })
        .collect()
}

/// Whether the heading is in a selected section, including a descendant of it.
pub(crate) fn section_within(
    document: &str,
    requested: &str,
    select: impl Fn(&str) -> bool,
) -> bool {
    let lines: Vec<&str> = document.lines().collect();
    let sections = spans(&lines);
    let Some((start, ..)) = sections
        .iter()
        .find(|(.., heading)| anchor(heading) == requested)
    else {
        return false;
    };
    sections
        .iter()
        .any(|(lower, upper, _, heading)| lower <= start && start < upper && select(heading))
}

/// `document` without the sections `drop` picks (below the title), each replaced by a line
/// saying it was left out. A dropped section takes its subsections with it.
pub(crate) fn redact(document: &str, drop: impl Fn(&Section) -> bool) -> String {
    redact_sections(document, 2, drop, |heading| {
        format!("(The section \"{heading}\" is for the root agent only and is left out.)")
    })
}

/// Removes the selected sections, along with all descendants, and records why.
pub(crate) fn redact_sections(
    document: &str,
    minimum_level: usize,
    drop: impl Fn(&Section) -> bool,
    note: impl Fn(&str) -> String,
) -> String {
    let lines: Vec<&str> = document.lines().collect();
    let mut cut: Vec<(usize, usize, String)> = Vec::new();
    for (start, end, level, heading) in spans(&lines) {
        if level < minimum_level || cut.iter().any(|(s, e, _)| *s <= start && start < *e) {
            continue;
        }
        let section = Section {
            anchor: anchor(&heading),
            text: lines[start..end].join("\n"),
            heading,
            level,
        };
        if drop(&section) {
            cut.push((start, end, section.heading));
        }
    }
    if cut.is_empty() {
        return document.to_string();
    }
    let mut out = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if let Some((_, end, heading)) = cut.iter().find(|(start, _, _)| *start == index) {
            out.push(note(heading));
            out.push(String::new());
            index = *end;
        } else {
            out.push(lines[index].to_string());
            index += 1;
        }
    }
    out.join("\n")
}

/// The lines of `text` that carry content: not blank, not a heading, not a `Role:` line, and
/// outside front matter.
fn body_lines(text: &str) -> impl Iterator<Item = &str> {
    let (_, body) = imperium_api::markdown::front_matter(text);
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("Role:"))
}

/// Where a stub sends its reader: `Moved to skill \`<name>\`` (optionally followed by
/// `(supporting file \`<file>\`)`) as the only content of `text`, every such line naming the
/// same skill. Returns the skill's name and the supporting file, if one is named.
pub(crate) fn moved_to(text: &str) -> Option<(String, Option<String>)> {
    let mut found: Option<(String, Option<String>)> = None;
    for line in body_lines(text) {
        let rest = line.strip_prefix("Moved to skill `")?;
        let (name, after) = rest.split_once('`')?;
        let file = after
            .trim_start()
            .strip_prefix("(supporting file `")
            .and_then(|rest| rest.split_once('`'))
            .map(|(file, _)| file.to_string());
        let this = (name.to_string(), file);
        match &found {
            Some(first) if *first != this => return None,
            _ => found = Some(this),
        }
    }
    found
}

/// Whether a file is for the root agent only. Read so that a misplaced marker still counts: a
/// role line that says `root` (`Role: root.`) or a line starting `Root only` anywhere before the
/// file's first section (`##` or deeper), whether or not a title comes first; or front matter
/// whose `role` is root or whose `description` starts with `Root only`. Emphasis or a quote mark
/// around the marker (`**Role:** root`) does not hide it.
pub(crate) fn root_file(text: &str) -> bool {
    let (fields, body) = imperium_api::markdown::front_matter(text);
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key.trim().eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    if field("role").is_some_and(|role| root_marker(&format!("role: {role}")))
        || field("description").is_some_and(root_marker)
    {
        return true;
    }
    let mut fences = Fences::default();
    for line in body.lines().map(str::trim) {
        if fences.code(line) {
            continue;
        }
        let level = line.bytes().take_while(|&b| b == b'#').count();
        if level >= 2 && line.as_bytes().get(level) == Some(&b' ') {
            break;
        }
        if root_marker(line) {
            return true;
        }
    }
    false
}

/// Whether a file declares itself for every role: a `Role: shared` line before its first section.
pub(crate) fn shared_file(text: &str) -> bool {
    let (_, body) = imperium_api::markdown::front_matter(text);
    let mut fences = Fences::default();
    for line in body.lines().map(str::trim) {
        if fences.code(line) {
            continue;
        }
        let level = line.bytes().take_while(|&b| b == b'#').count();
        if level >= 2 && line.as_bytes().get(level) == Some(&b' ') {
            break;
        }
        let low = line.trim_start_matches(['>', ' ']).replace(['*', '_'], "");
        if low
            .trim()
            .to_lowercase()
            .strip_prefix("role: shared")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', ',', ';', ' ']))
        {
            return true;
        }
    }
    false
}

/// Whether a section (its text, heading first) is marked for the root agent only: its heading
/// says `(root only)`, or its first line of content starts with `Root only`.
pub(crate) fn root_section(section: &Section) -> bool {
    section.heading.to_lowercase().contains("(root only)")
        || section
            .text
            .lines()
            .skip(1)
            .map(str::trim)
            .find(|line| !line.is_empty())
            .is_some_and(|line| !line.starts_with('#') && root_marker(line))
}

/// Whether a line is a root marker, `Role: root` or `Root only`, emphasis and a quote mark
/// ignored.
fn root_marker(line: &str) -> bool {
    let low = line
        .trim_start_matches(['>', ' '])
        .replace(['*', '_'], "")
        .trim()
        .to_lowercase();
    low.starts_with("root only")
        || low
            .strip_prefix("role: root")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', ',', ';', ' ']))
}

/// The cells of a Markdown table row, trimmed; `None` for a line that is not a row. As GitHub
/// reads tables, `\|` is a pipe inside a cell; a pipe inside a code span does not end its cell
/// either, so a row's cells are never shifted where its author did not mean them to be.
pub(crate) fn cells(line: &str) -> Option<Vec<String>> {
    let inner = line.trim().strip_prefix('|')?;
    let code = code_spans(inner);
    let in_code = |at: usize| code.iter().any(|span| span.contains(&at));
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut closed = false;
    let mut chars = inner.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        closed = false;
        if c == '\\' && chars.peek().is_some_and(|(_, next)| *next == '|') {
            chars.next();
            cell.push('|');
        } else if c == '|' && !in_code(at) {
            cells.push(cell.trim().to_string());
            cell.clear();
            closed = true;
        } else {
            cell.push(c);
        }
    }
    if !closed {
        cells.push(cell.trim().to_string());
    }
    Some(cells)
}

/// The byte ranges of the closed code spans in `text`: a run of backticks up to the next run of
/// the same length. A run that is never closed is literal backticks.
fn code_spans(text: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    let run_at = |at: usize| bytes[at..].iter().take_while(|&&b| b == b'`').count();
    let mut spans = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'`' {
            at += 1;
            continue;
        }
        let run = run_at(at);
        let mut search = at + run;
        let mut close = None;
        while search < bytes.len() {
            if bytes[search] != b'`' {
                search += 1;
                continue;
            }
            let other = run_at(search);
            if other == run {
                close = Some(search + other);
                break;
            }
            search += other;
        }
        match close {
            Some(end) => {
                spans.push(at..end);
                at = end;
            }
            None => at += run,
        }
    }
    spans
}

/// Whether a row is a table's header separator (`| --- | :-: |`).
pub(crate) fn separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let cell = cell.trim_matches(':');
            !cell.is_empty() && cell.chars().all(|c| c == '-')
        })
}

/// A skill named in a table cell: `` skill `<prefix>:<name>` `` or a code span holding
/// `<prefix>:<name>`, with the parenthesised text right after it, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillMention {
    pub name: String,
    pub qualifier: Option<String>,
}

/// The skills a cell names. Only namespaced names count, so other code spans are not skills.
pub(crate) fn skill_mentions(cell: &str) -> Vec<SkillMention> {
    let mut found = Vec::new();
    let mut rest = cell;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else { break };
        let span = &after[..close];
        rest = &after[close + 1..];
        let named = span.split_once(':').is_some_and(|(prefix, name)| {
            let ok = |part: &str| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            };
            ok(prefix) && ok(name)
        });
        if !named {
            continue;
        }
        let qualifier = rest
            .trim_start()
            .strip_prefix('(')
            .and_then(|inner| inner.split_once(')'))
            .map(|(inner, _)| inner.trim().to_string())
            .filter(|inner| !inner.is_empty());
        found.push(SkillMention {
            name: span.to_string(),
            qualifier,
        });
    }
    found
}

/// A link target resolved against the folder of the file it is in (`base`, relative to the
/// pack root, `""` for the root) and normalised: `workflows/../guides/x.md#a` becomes
/// `guides/x.md#a`, and `${CLAUDE_PLUGIN_ROOT}/x.md` is `x.md`. A target that only names a
/// section (`#a`) stays in `file`. `None` when the target leaves the pack, is external, or is
/// empty.
pub(crate) fn resolve_link(base: &str, file: &str, target: &str) -> Option<String> {
    if target.contains("://") || target.starts_with("mailto:") {
        return None;
    }
    let (path, anchor) = target.split_once('#').unwrap_or((target, ""));
    let joined = if path.is_empty() {
        file.to_string()
    } else if let Some(rooted) = path.strip_prefix("${CLAUDE_PLUGIN_ROOT}/") {
        rooted.to_string()
    } else if path.starts_with('/') || path.contains(':') {
        return None;
    } else if base.is_empty() {
        path.to_string()
    } else {
        format!("{base}/{path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let path = parts.join("/");
    Some(if anchor.is_empty() {
        path
    } else {
        format!("{path}#{anchor}")
    })
}

/// Rewrites inline destinations and keeps code fences and external URLs verbatim.
pub(crate) fn rewrite_links(document: &str, resolve: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(document.len());
    let mut fences = Fences::default();
    for line in document.split_inclusive('\n') {
        if fences.code(line) {
            out.push_str(line);
            continue;
        }
        let mut start = 0;
        for link in links(line) {
            let Some(replacement) = resolve(&link.target) else {
                continue;
            };
            out.push_str(&line[start..link.target_range.start]);
            out.push_str(&replacement);
            start = link.target_range.end;
        }
        out.push_str(&line[start..]);
    }
    out
}

const STOPWORDS: [&str; 30] = [
    "the", "and", "for", "with", "that", "this", "are", "was", "but", "not", "you", "your", "use",
    "how", "what", "which", "when", "where", "who", "why", "can", "should", "from", "into", "its",
    "any", "all", "has", "have", "need",
];

/// Matching terms: lowercase words of three letters or more, minus common filler words.
pub(crate) fn terms(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.len() >= 3 && !STOPWORDS.contains(&word.as_str()))
        .collect()
}

/// Whether two terms are the same word: equal, or one of four letters or more begins the
/// other (`debug` and `debugging`, `push` and `pushes`).
pub(crate) fn same_word(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short == long || (short.len() >= 4 && long.starts_with(short))
}

/// How many of `wanted` appear in `have`.
pub(crate) fn overlap(wanted: &BTreeSet<String>, have: &BTreeSet<String>) -> usize {
    wanted
        .iter()
        .filter(|term| have.iter().any(|other| same_word(term, other)))
        .count()
}

/// Rough tokens in a text: four characters a token.
pub(crate) fn tokens(text: &str) -> u32 {
    u32::try_from(text.len().div_ceil(4)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_keep_code_in_the_lead_and_the_label() {
        let line = "Use `[label]` then [Guide `](x)`]( ../guide.md ) and ![logo](logo.png).";
        let found = links(line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].lead, "Use `[label]` then ");
        assert_eq!(found[0].text, "Guide `](x)`");
        assert_eq!(found[0].target, "../guide.md");
        assert_eq!(&line[found[0].target_range.clone()], " ../guide.md ");
    }

    #[test]
    fn links_keep_the_words_before_them() {
        let found = links(
            "- Local edits/Git mutations: [Git usage](guides/git-usage.md); parallel writes: [Worktrees](guides/git-worktrees.md#parallel-work).",
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].lead, "- Local edits/Git mutations: ");
        assert_eq!(found[1].lead, "; parallel writes: ");
        assert_eq!(found[1].target, "guides/git-worktrees.md#parallel-work");
        assert!(links("![logo](a.png) plain").is_empty());
    }

    #[test]
    fn rewrite_links_preserves_fenced_examples_and_resumes_after_closing() {
        let examples = [
            "````markdown\n```\n[Example](example.md)\n````\n",
            "~~~~text\r\n````\r\n~~~\r\n[Example](example.md)\r\n~~~~~ \t\r\n",
            "```text\n```` still inside\n[Example](example.md)\n```\n",
        ];
        for example in examples {
            let input = format!("[Before](example.md)\n{example}[After](example.md)");
            let expected = format!("[Before](pack:example.md)\n{example}[After](pack:example.md)");
            let rewritten = rewrite_links(&input, |target| {
                (target == "example.md").then(|| "pack:example.md".to_string())
            });
            assert_eq!(rewritten, expected);
        }
    }

    #[test]
    fn sections_follow_the_fence_that_is_open() {
        for example in [
            "~~~\n## Example (Claude lane)\n~~~\n",
            "````\n```\n## Example (Claude lane)\n````\n",
            "~~~~\n~~~\n## Example (Claude lane)\n~~~~\n",
            "```\n``` not a close\n## Example (Claude lane)\n```\n",
        ] {
            let kept = format!("## Shared\n{example}");
            let document = format!("{kept}## Hidden (Claude lane)\nsecret\n");
            let cut = |section: &Section| section.heading.ends_with("(Claude lane)");
            let served = redact_sections(&document, 1, cut, |_| "left out".into());
            assert_eq!(served, format!("{kept}left out\n"), "{example}");
        }
        // A code span at the start of a line opens no fence.
        let document = "```x``` text\n## Hidden (Claude lane)\nsecret\n";
        let served = redact_sections(document, 1, |_| true, |_| "left out".into());
        assert_eq!(served, "```x``` text\nleft out\n");
        assert!(root_file("````\n```\n````\nRole: root.\n"));
    }

    #[test]
    fn prose_edits_leave_code_as_written() {
        let document = "a `a` a\n~~~\na\n~~~\n```sh\na\n```\na\n";
        assert_eq!(
            map_prose(document, |prose| prose.replace('a', "b")),
            "b `a` b\n~~~\na\n~~~\n```sh\na\n```\nb\n"
        );
    }

    #[test]
    fn sections_split_by_level_and_ignore_fences() {
        let doc = "# Title\nintro\n## Shared validation rules\nrule\n```\n# not a heading\n```\n### Detail\nx\n## Next\ny\n";
        let found = sections(doc);
        let anchors: Vec<_> = found.iter().map(|s| s.anchor.as_str()).collect();
        assert_eq!(
            anchors,
            ["title", "shared-validation-rules", "detail", "next"]
        );
        assert!(found[1].text.contains("### Detail"));
        assert!(!found[1].text.contains("## Next"));
        assert_eq!(
            anchor("Success criteria for 1.0"),
            "success-criteria-for-10"
        );
    }

    #[test]
    fn links_resolve_against_their_file_and_are_normalised() {
        let leaf = "workflows/AGENTS.leaf.md";
        assert_eq!(
            resolve_link(
                "workflows",
                leaf,
                "../guides/validation.md#shared-validation-rules"
            )
            .as_deref(),
            Some("guides/validation.md#shared-validation-rules")
        );
        assert_eq!(
            resolve_link("workflows", leaf, "./root-dispatch.md").as_deref(),
            Some("workflows/root-dispatch.md")
        );
        assert_eq!(
            resolve_link("workflows", leaf, "#leaf-index").as_deref(),
            Some("workflows/AGENTS.leaf.md#leaf-index")
        );
        assert_eq!(
            resolve_link(
                "skills/x",
                "skills/x/SKILL.md",
                "${CLAUDE_PLUGIN_ROOT}/guides/a.md"
            )
            .as_deref(),
            Some("guides/a.md")
        );
        assert_eq!(resolve_link("", "AGENTS.md", "../outside.md"), None);
        assert_eq!(resolve_link("workflows", leaf, "../../outside.md"), None);
        assert_eq!(
            resolve_link("", "AGENTS.md", "https://example.com/a.md"),
            None
        );
        assert_eq!(resolve_link("", "AGENTS.md", "/etc/passwd"), None);
    }

    #[test]
    fn stubs_name_their_skill_only_when_that_is_all_they_say() {
        assert_eq!(
            moved_to(
                "# Old\n\nRole: shared. Load when: a link points here.\n\nMoved to skill `doctrine:debugging`.\n"
            ),
            Some(("doctrine:debugging".to_string(), None))
        );
        assert_eq!(
            moved_to("# Old\n\n## A\n\nMoved to skill `d:x`.\n\n### B\n\nMoved to skill `d:x`.\n"),
            Some(("d:x".to_string(), None))
        );
        assert_eq!(
            moved_to("Moved to skill `d:gha` (supporting file `local-rehearsal.md`).\n"),
            Some(("d:gha".to_string(), Some("local-rehearsal.md".to_string())))
        );
        assert_eq!(
            moved_to("## A\n\nMoved to skill `d:x`.\n\n## B\n\nMoved to skill `d:y`.\n"),
            None
        );
        assert_eq!(moved_to("## A\n\nMoved to skill `d:x`.\nAnd more.\n"), None);
        assert_eq!(moved_to("# Empty\n"), None);
    }

    #[test]
    fn root_marks_are_read_from_role_lines_and_sections() {
        assert!(root_file(
            "---\nname: x\n---\n\n# Title\n\nRole: root. Load when: always.\n"
        ));
        assert!(root_file("# Title\n\nRoot only: load before closing.\n"));
        assert!(!root_file(
            "# Title\n\nRole: shared. Load when: root asks.\n"
        ));
        assert!(!root_file("# Title\n\nRole: rootish.\n"));
        // A misplaced marker still counts: before the title, without one, emphasised, or in the
        // front matter.
        assert!(root_file("Intro.\n\n# Title\n\nRole: root.\n"));
        assert!(root_file("Role: root. Load when: always.\n\n## Section\n"));
        assert!(root_file("# Title\n\nIntro.\n\n**Role:** root\n"));
        assert!(root_file("---\nname: x\nrole: root\n---\n\n# Title\n"));
        assert!(root_file(
            "---\nname: x\ndescription: Root only. Plans.\n---\n\n# Title\n"
        ));
        // A marker inside a section marks that section, not the file; code is not a marker.
        assert!(!root_file("# Title\n\n## Section\n\nRole: root.\n"));
        assert!(!root_file("# Title\n\n```\nRole: root.\n```\n"));
        let found = sections(
            "# T\n\n## Ceiling\n\nRoot only; leaves skip.\n\n## Scope (root only)\n\nx\n\n## Other\n\nThe root only reads.\n",
        );
        let marked: Vec<bool> = found.iter().map(root_section).collect();
        assert_eq!(marked, [false, true, true, false]);
    }

    #[test]
    fn skill_mentions_and_table_cells_are_read() {
        let found = skill_mentions(
            "skill `doctrine:ci-and-hardware` (CI-first checks; Parallel CI), then `doctrine:debugging`, not `docs/plans/` or `a b`",
        );
        assert_eq!(
            found,
            [
                SkillMention {
                    name: "doctrine:ci-and-hardware".into(),
                    qualifier: Some("CI-first checks; Parallel CI".into()),
                },
                SkillMention {
                    name: "doctrine:debugging".into(),
                    qualifier: None,
                },
            ]
        );
        assert_eq!(
            cells("| Trigger | Load |").unwrap(),
            ["Trigger".to_string(), "Load".to_string()]
        );
        assert!(separator(&cells("| ------- | :--: |").unwrap()));
        assert!(!separator(&cells("| a | --- |").unwrap()));
        assert!(cells("not a row").is_none());
        // Escaped pipes and pipes in code spans stay in their cell.
        assert_eq!(
            cells(r"| a \| b | `x | y` | ``p ` | q`` | c |").unwrap(),
            ["a | b", "`x | y`", "``p ` | q``", "c"]
        );
        // An unclosed backtick is literal: the pipes after it still split.
        assert_eq!(cells("| `a | b |").unwrap(), ["`a", "b"]);
        assert_eq!(cells("| a | |").unwrap(), ["a", ""]);
        assert_eq!(cells("| a | b").unwrap(), ["a", "b"]);
    }

    #[test]
    fn redaction_drops_marked_sections_with_their_subsections() {
        let doc = "# T\n\nintro\n\n## Ceiling\n\nRoot only.\n\n### Detail\n\nsecret\n\n## Scope\n\nkept\n";
        let out = redact(doc, root_section);
        assert!(out.contains("intro") && out.contains("kept"), "{out}");
        assert!(
            !out.contains("secret") && !out.contains("### Detail"),
            "{out}"
        );
        assert!(
            out.contains("\"Ceiling\" is for the root agent only"),
            "{out}"
        );
        assert_eq!(redact(doc, |_| false), doc);
    }

    #[test]
    fn related_word_forms_overlap() {
        let label = terms("Incorrect behavior or incidents: Debugging");
        assert_eq!(overlap(&terms("debug the crash"), &label), 1);
        assert_eq!(
            overlap(&terms("push the branch"), &terms("pushes/PRs/merges")),
            1
        );
        assert_eq!(overlap(&terms("the git log"), &terms("digit")), 0);
    }
}
