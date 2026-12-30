//! `tool_search`: ranking the universe against a query and rendering what it found.

use serde_json::Value;

use super::*;
use crate::agent::call_repair::edit_distance;

/// Most bytes of full schemas one search result holds (the first schema, and every schema
/// asked for by exact name, are returned in full whatever their size).
pub(in crate::agent) const SEARCH_CAP: usize = 8_000;
/// Most schemas a query returns in full, and most further tools it lists by name.
const FULL_RESULTS: usize = 5;
const LISTED_RESULTS: usize = 10;
/// Most close names offered for a name that is not a tool.
const CLOSE_NAMES: usize = 3;

/// The labelled parts of a `tool_search` result: each full schema counts under its tool's source
/// category (`source` names it), the rest of the text as a tool result. `None` when the result
/// holds no schema (or is not a search result).
pub(in crate::agent) fn search_spans(
    output: &str,
    source: impl Fn(&str) -> Category,
) -> Option<Spans> {
    let value: Value = serde_json::from_str(output).ok()?;
    let tools = value.get("tools")?.as_array()?;
    let mut parts: Spans = Vec::new();
    let mut cursor = 0;
    for tool in tools {
        let text = tool.to_string();
        let Some(found) = output.get(cursor..).and_then(|rest| rest.find(&text)) else {
            continue;
        };
        let start = cursor + found;
        if start > cursor {
            parts.push((Category::ToolResults, cursor..start));
        }
        let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
        parts.push((source(name), start..start + text.len()));
        cursor = start + text.len();
    }
    if parts.is_empty() {
        return None;
    }
    if cursor < output.len() {
        parts.push((Category::ToolResults, cursor..output.len()));
    }
    Some(parts)
}

/// What a `tool_search` found.
#[derive(Debug, Default, PartialEq)]
pub(in crate::agent) struct Found {
    /// Tools in full: name, description and parameters.
    pub tools: Vec<Value>,
    /// Further tools as `name: first sentence`.
    pub more: Vec<String>,
    /// Names that are no tool, with the close names.
    pub unknown: Vec<Value>,
    /// The names in `tools`.
    pub shown: Vec<String>,
}

impl Found {
    /// The result text the model reads.
    pub(in crate::agent) fn render(&self) -> String {
        serde_json::json!({
            "tools": self.tools,
            "more": self.more,
            "unknown": self.unknown,
        })
        .to_string()
    }
}

fn entry(spec: &ToolSpec) -> Value {
    serde_json::json!({
        "name": spec.name,
        "description": spec.description,
        "parameters": spec.parameters,
    })
}

/// The first sentence of a description (at most its first line).
pub(crate) fn first_sentence(description: &str) -> &str {
    let end = [
        description.find(". ").map(|at| at + 1),
        description.find('\n'),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(description.len());
    description[..end].trim()
}

fn listed(spec: &ToolSpec) -> String {
    format!("{}: {}", spec.name, first_sentence(&spec.description))
}

/// `name: first sentence` lines for `specs`, as many as fit in the result cap.
fn catalog_lines(specs: &[&ToolSpec]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut bytes = 0;
    for (index, spec) in specs.iter().enumerate() {
        let line = listed(spec);
        if bytes + line.len() > SEARCH_CAP {
            lines.push(format!(
                "... and {} more: search with words from their names",
                specs.len() - index
            ));
            break;
        }
        bytes += line.len();
        lines.push(line);
    }
    lines
}

/// The words of a query that can match a name or description.
fn query_words(query: &str) -> Vec<String> {
    const STOP: [&str; 8] = ["the", "and", "for", "with", "from", "that", "this", "tool"];
    query
        .split(|character: char| !character.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.chars().count() >= 2 && !STOP.contains(&word.as_str()))
        .collect()
}

/// How well a tool matches the words: a hit in the name counts three, one in the description one.
fn score(spec: &ToolSpec, words: &[String]) -> usize {
    let name = spec.name.to_lowercase();
    let description = spec.description.to_lowercase();
    words
        .iter()
        .map(|word| {
            (if name.contains(word.as_str()) { 3 } else { 0 })
                + usize::from(description.contains(word.as_str()))
        })
        .sum()
}

/// Up to three tool names close to `name`.
fn close_names(name: &str, specs: &[ToolSpec]) -> Vec<String> {
    if name.is_empty() {
        return Vec::new();
    }
    let wanted = name.to_lowercase();
    let mut near: Vec<(usize, &str)> = specs
        .iter()
        .filter_map(|spec| {
            let other = spec.name.to_lowercase();
            let distance = edit_distance(&wanted, &other);
            let reach = (wanted.chars().count().max(other.chars().count()) / 3).max(2);
            (distance <= reach || other.contains(&wanted) || wanted.contains(&other))
                .then_some((distance, spec.name.as_str()))
        })
        .collect();
    near.sort_unstable();
    near.into_iter()
        .take(CLOSE_NAMES)
        .map(|(_, name)| name.to_string())
        .collect()
}

/// Finds tools in the universe `specs`, whose deferred tools are at `catalog`.
///
/// `names` (exact names, or a prefix ending in `*`) return those tools in full, all of them
/// whatever their size. Otherwise `query` ranks the deferred tools by its words: the best
/// five come back in full while their schemas fit in [`SEARCH_CAP`] (the first always does),
/// the rest and up to ten further matches as one-line entries. Neither lists the catalog.
pub(in crate::agent) fn search(
    specs: &[ToolSpec],
    catalog: &[usize],
    query: &str,
    names: &[String],
) -> Found {
    let mut found = Found::default();
    if !names.is_empty() {
        let mut bytes = 0;
        for requested in names {
            let requested = requested.trim();
            let prefix = requested
                .strip_suffix('*')
                .filter(|prefix| !prefix.is_empty());
            let matches: Vec<&ToolSpec> = match prefix {
                Some(prefix) => specs
                    .iter()
                    .filter(|spec| spec.name.starts_with(prefix))
                    .collect(),
                None => specs.iter().filter(|spec| spec.name == requested).collect(),
            };
            if matches.is_empty() {
                found.unknown.push(serde_json::json!({
                    "name": requested,
                    "close": close_names(requested, specs),
                }));
            }
            for spec in matches {
                if found.shown.contains(&spec.name) {
                    continue;
                }
                let value = entry(spec);
                let size = value.to_string().len();
                // An exact name is returned whole whatever its size; a prefix stops at the cap
                // like a query does, after the first schema, and lists the rest.
                if prefix.is_none() || found.tools.is_empty() || bytes + size <= SEARCH_CAP {
                    bytes += size;
                    found.shown.push(spec.name.clone());
                    found.tools.push(value);
                } else {
                    found.more.push(listed(spec));
                }
            }
        }
        return found;
    }
    let deferred: Vec<&ToolSpec> = catalog.iter().map(|index| &specs[*index]).collect();
    let words = query_words(query);
    let mut ranked: Vec<(usize, usize)> = deferred
        .iter()
        .enumerate()
        .map(|(position, spec)| (score(spec, &words), position))
        .filter(|(score, _)| *score > 0)
        .collect();
    if words.is_empty() || ranked.is_empty() {
        found.more = catalog_lines(&deferred);
        return found;
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut bytes = 0;
    let mut spilled = Vec::new();
    let mut rest = Vec::new();
    for (rank, (_, position)) in ranked.into_iter().enumerate() {
        let spec = deferred[position];
        if rank < FULL_RESULTS {
            let value = entry(spec);
            let size = value.to_string().len();
            if found.tools.is_empty() || bytes + size <= SEARCH_CAP {
                bytes += size;
                found.shown.push(spec.name.clone());
                found.tools.push(value);
            } else {
                spilled.push(listed(spec));
            }
        } else if rest.len() < LISTED_RESULTS {
            rest.push(listed(spec));
        }
    }
    found.more = spilled;
    found.more.extend(rest);
    found
}

/// A search made over the shown tools, with every name and description the engine's again.
pub(super) fn unshow(
    mut found: Found,
    specs: &[ToolSpec],
    renames: &crate::tool_edits::Resolved,
) -> Found {
    let own = |name: &str| specs.iter().find(|spec| spec.name == renames.engine(name));
    found.tools = found
        .tools
        .into_iter()
        .map(|value| {
            let spec = value["name"].as_str().and_then(own);
            spec.map_or(value.clone(), entry)
        })
        .collect();
    found.more = found
        .more
        .into_iter()
        .map(
            |line| match line.split_once(": ").and_then(|(name, _)| own(name)) {
                Some(spec) => listed(spec),
                None => line,
            },
        )
        .collect();
    found.shown = found
        .shown
        .iter()
        .map(|name| renames.engine(name).to_string())
        .collect();
    for item in &mut found.unknown {
        if let Some(Value::Array(close)) = item.get_mut("close") {
            for name in close {
                if let Some(text) = name.as_str() {
                    *name = Value::from(renames.engine(text));
                }
            }
        }
    }
    found
}
