//! Moving saved permission rules to Claude Code's three lists, and the report of what changed.
//!
//! The older shape is `rules = [{ tool, pattern, action }]`; the newer is `allow`, `ask` and
//! `deny` lists of rule strings ([`crate::rules::Rule`]). [`convert_rules`] turns the first into
//! the second without changing what the user decided:
//!
//! - a rule that would allow **more** in the new grammar (a `*` inside a word crosses spaces; `?`
//!   is no wildcard), or that lets a command run any code (an interpreter, a shell, a wrapper, a
//!   runner, or every command), is not converted into `allow`: it is kept as a
//!   [`Review`] ("needs review, not applied") until the user accepts or narrows it;
//! - an allow rule is only ever built from the rule's own text, never from a normalised guess:
//!   anything this module cannot read with certainty is held, not allowed;
//! - a deny or ask rule that cannot be written exactly is widened to the whole tool (never
//!   dropped), and says so in [`Conversion::notes`].
//!
//! Nothing here decides a call: evaluation still uses the older engine.

use std::fmt::Write as _;

use imperium_api::{PermissionRule, RuleAction};

use crate::permissions::{action_glob, over_broad_command};
use crate::rules::{Canonical, PATH_NAMED_TOOLS, Rule, RuleKind, canonical_tool};

/// Whose rules are being converted, which decides what a relative path pattern means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The user's own file: `/` is the config folder, so a relative path stays relative to the
    /// working directory.
    User,
    /// An environment's rules (`environments.json`): `/` is the environment's first folder, which
    /// is what a relative path meant.
    Environment,
}

/// An allow rule that is kept and not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// The rule as it would be written in the `allow` list.
    pub rule: String,
    /// The older rule it came from, as `allow run_command "cargo run"`.
    pub from: String,
    /// Why it is not applied.
    pub why: String,
}

/// The result of converting a list of older rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversion {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// Allow rules held back ("needs review, not applied").
    pub review: Vec<Review>,
    /// What changed meaning or shape without being held back: relative paths anchored, deny and
    /// ask rules widened.
    pub notes: Vec<String>,
}

/// One older rule being converted.
struct Source<'a> {
    rule: &'a PermissionRule,
    kind: RuleKind,
    scope: Scope,
    from: String,
}

/// The tools the older engine named, which a tool-name glob (`*_file`) can stand for.
const KNOWN_TOOLS: [&str; 10] = [
    "run_command",
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "write_file",
    "edit_file",
    "web_fetch",
    "web_search",
    "spawn_agent",
];

/// What a `{ tool = "*", action = "allow" }` rule with no pattern allows, as bare tools. `Bash`
/// is left out on purpose: a rule that allows every command is held ([`convert_rules`]).
const WILDCARD_ALLOWS: [&str; 6] = [
    "Read",
    "Edit",
    "WebFetch",
    "WebSearch",
    "git_commit",
    "open_pull_request",
];

fn kind_of(action: RuleAction) -> RuleKind {
    match action {
        RuleAction::Allow => RuleKind::Allow,
        RuleAction::Ask => RuleKind::Ask,
        RuleAction::Deny => RuleKind::Deny,
    }
}

fn action_name(action: RuleAction) -> &'static str {
    match action {
        RuleAction::Allow => "allow",
        RuleAction::Ask => "ask",
        RuleAction::Deny => "deny",
    }
}

/// An older rule as the report shows it: `allow run_command "cargo test"`.
#[must_use]
pub fn describe(rule: &PermissionRule) -> String {
    let (tool, pattern) = (rule.tool.trim(), rule.pattern.trim());
    if pattern.is_empty() {
        format!("{} {tool}", action_name(rule.action))
    } else {
        format!("{} {tool} \"{pattern}\"", action_name(rule.action))
    }
}

fn patternless(pattern: &str) -> bool {
    matches!(pattern, "" | "*" | "**")
}

/// Converts older rules (in order) into the three lists. See the module comment for what is
/// held back and what is widened.
#[must_use]
pub fn convert_rules(rules: &[PermissionRule], scope: Scope) -> Conversion {
    rules.iter().fold(Conversion::default(), |mut out, rule| {
        convert_one(rule, scope, &mut out);
        out
    })
}

fn convert_one(rule: &PermissionRule, scope: Scope, out: &mut Conversion) {
    let source = Source {
        rule,
        kind: kind_of(rule.action),
        scope,
        from: describe(rule),
    };
    let tool = rule.tool.trim();
    let pattern = rule.pattern.trim();
    if tool == "*" {
        return wildcard_tool(&source, pattern, out);
    }
    if tool.contains('*') {
        return tool_glob(&source, tool, pattern, out);
    }
    match canonical_tool(tool) {
        Some(Canonical::Bash) => command(&source, pattern, out),
        // `Read` also shows a file's contents: an allow that only listed or searched
        // (`list_dir`, `glob`, `grep`) is held rather than widened to it.
        Some(Canonical::Read) if source.kind == RuleKind::Allow && !reads_contents(tool) => {
            let held = if patternless(pattern) {
                "Read".to_string()
            } else {
                format!("Read({pattern})")
            };
            out.hold(
                &source,
                held,
                "it allowed only listing or searching, and `Read` also shows file contents",
            );
        }
        Some(Canonical::Read) => path_tool(&source, "Read", pattern, out),
        Some(Canonical::Edit) => path_tool(&source, "Edit", pattern, out),
        Some(Canonical::WebFetch) => web_fetch(&source, pattern, out),
        Some(Canonical::WebSearch) => with_argument(&source, "WebSearch", pattern, false, out),
        Some(Canonical::Agent) => with_argument(&source, "Agent", pattern, true, out),
        None if source.kind != RuleKind::Allow && PATH_NAMED_TOOLS.contains(&tool) => {
            path_tool(&source, tool, pattern, out);
        }
        None => with_argument(&source, tool, pattern, !tool.starts_with("mcp__"), out),
    }
}

/// Whether a tool that `Read` names already showed file contents (`read_file`), unlike the
/// tools that only list or search (`list_dir`, `glob`, `grep`).
fn reads_contents(tool: &str) -> bool {
    matches!(tool, "read_file" | "Read")
}

impl Conversion {
    fn list(&mut self, kind: RuleKind) -> &mut Vec<String> {
        match kind {
            RuleKind::Allow => &mut self.allow,
            RuleKind::Ask => &mut self.ask,
            RuleKind::Deny => &mut self.deny,
        }
    }

    fn push(&mut self, kind: RuleKind, text: String) {
        let list = self.list(kind);
        if !list.contains(&text) {
            list.push(text);
        }
    }

    fn hold(&mut self, source: &Source<'_>, rule: String, why: impl Into<String>) {
        if self.review.iter().any(|known| known.rule == rule) {
            return;
        }
        self.review.push(Review {
            rule,
            from: source.from.clone(),
            why: why.into(),
        });
    }

    /// Adds `text` to the rule's list when it parses there. An allow rule that does not parse is
    /// held; a deny or ask rule that does not parse is widened to `bare` (the whole tool), or to
    /// `*` when even that does not parse, so a restriction is never lost.
    fn emit(&mut self, source: &Source<'_>, text: String, bare: &str) {
        match Rule::parse(&text, source.kind) {
            Ok(_) => self.push(source.kind, text),
            Err(error) if source.kind == RuleKind::Allow => {
                self.hold(source, text, error.to_string());
            }
            Err(error) => {
                let fallback = if Rule::parse(bare, source.kind).is_ok() {
                    bare
                } else {
                    "*"
                };
                self.notes.push(format!(
                    "{}: `{text}` is not a rule Claude Code reads ({error}); it applies as \
                     `{fallback}`, which is wider",
                    source.from
                ));
                self.push(source.kind, fallback.to_string());
            }
        }
    }

    /// Writes a deny or ask rule for the whole tool because the original could not be written
    /// exactly, or holds an allow rule.
    fn inexact(&mut self, source: &Source<'_>, held: String, bare: &str, why: &str) {
        if source.kind == RuleKind::Allow {
            self.hold(source, held, why);
        } else {
            self.notes.push(format!(
                "{}: {why}; it applies to every use of `{bare}`, which is wider",
                source.from
            ));
            self.emit(source, bare.to_string(), "*");
        }
    }
}

// ---- `*` and tool-name globs ----

fn wildcard_tool(source: &Source<'_>, pattern: &str, out: &mut Conversion) {
    if patternless(pattern) {
        if source.kind == RuleKind::Allow {
            for tool in WILDCARD_ALLOWS {
                out.emit(source, tool.to_string(), tool);
            }
            out.hold(
                source,
                "Bash".to_string(),
                "it allows every command; full access mode is how to run commands unasked",
            );
            out.notes.push(format!(
                "{}: allows only the tools named; MCP servers need their own rules",
                source.from
            ));
        } else {
            out.emit(source, "*".to_string(), "*");
        }
        return;
    }
    // The older engine tried the pattern on every call: as a path glob on a file tool's path and
    // as a command prefix on a command (its program reduced to the file name). A deny or ask
    // rule keeps both forms whatever the pattern looks like; an allow rule only the one its
    // shape suggests, which is narrower.
    let several_words = pattern.split_whitespace().nth(1).is_some();
    if source.kind != RuleKind::Allow || !several_words {
        path_tool(source, "Read", pattern, out);
        path_tool(source, "Edit", pattern, out);
    }
    if source.kind != RuleKind::Allow || several_words {
        command(source, pattern, out);
    }
}

fn tool_glob(source: &Source<'_>, tool: &str, pattern: &str, out: &mut Conversion) {
    let matches = action_glob(source.rule.action);
    let matched: Vec<&str> = KNOWN_TOOLS
        .into_iter()
        .filter(|known| matches(tool, known, false))
        .collect();
    for known in &matched {
        let rule = PermissionRule {
            tool: (*known).to_string(),
            pattern: pattern.to_string(),
            action: source.rule.action,
        };
        convert_one(&rule, source.scope, out);
    }
    // The glob itself covers tools the older engine named only by pattern (browser, MCP, ...).
    if source.kind == RuleKind::Allow {
        if matched.is_empty() || !patternless(pattern) || Rule::parse(tool, source.kind).is_err() {
            out.hold(
                source,
                tool.to_string(),
                "a tool-name glob allows only when it starts with a literal `mcp__<server>__`",
            );
        } else {
            out.emit(source, tool.to_string(), tool);
        }
    } else if patternless(pattern) || matched.is_empty() {
        if !patternless(pattern) {
            out.notes.push(format!(
                "{}: a tool-name glob with a pattern cannot be written exactly; it applies to \
                 every use of `{tool}`, which is wider",
                source.from
            ));
        }
        out.emit(source, tool.to_string(), "*");
    }
}

// ---- commands ----

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// A program word reduced to its file name without `.exe`, `.cmd` or `.bat`, as the older engine
/// compared programs.
fn program_name(word: &str) -> String {
    let word = word.trim_matches(|c| c == '"' || c == '\'');
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let lower = name.to_ascii_lowercase();
    [".exe", ".cmd", ".bat"]
        .into_iter()
        .find(|suffix| lower.ends_with(suffix))
        .map_or(name, |suffix| &name[..name.len() - suffix.len()])
        .to_string()
}

fn command(source: &Source<'_>, pattern: &str, out: &mut Conversion) {
    let mut words: Vec<String> = pattern
        .split_whitespace()
        .skip_while(|word| is_assignment(word))
        .map(str::to_string)
        .collect();
    if words.is_empty() || patternless(pattern) {
        if source.kind == RuleKind::Allow {
            out.hold(
                source,
                "Bash".to_string(),
                "it allows every command; full access mode is how to run commands unasked",
            );
        } else {
            out.emit(source, "Bash".to_string(), "Bash");
        }
        return;
    }
    words[0] = program_name(&words[0]);
    if source.kind != RuleKind::Allow {
        return restrictive_command(source, words, out);
    }
    let lone_star = words.last().is_some_and(|word| word == "*");
    let wild_word = words
        .iter()
        .enumerate()
        .any(|(index, word)| word.contains(['*', '?']) && !(lone_star && index == words.len() - 1));
    let question = words.iter().any(|word| word.contains('?'));
    let joined = words.join(" ");
    let inner = if !lone_star && !wild_word {
        format!("{joined} *")
    } else {
        joined
    };
    let text = format!("Bash({inner})");
    let why = if pattern.contains('\\') {
        Some("it holds a backslash, which Claude Code's patterns read as an escape".to_string())
    } else if let Some(why) = over_broad_command(pattern) {
        Some(format!("it would let a command run any code ({why})"))
    } else if question {
        Some("`?` is not a wildcard in Claude Code's patterns".to_string())
    } else if wild_word {
        Some(
            "a `*` inside a word crosses spaces in Claude Code's patterns, so the rule would \
             allow more"
                .to_string(),
        )
    } else {
        None
    };
    match why {
        Some(why) => out.hold(source, text, why),
        None => out.emit(source, text, "Bash"),
    }
}

/// A deny or ask command rule, written to match at least every command the older rule matched.
///
/// The older engine matched by word prefix (the pattern's words start the command's words), and
/// Claude Code's patterns match the whole text, so the rule always ends in a `*` that reaches
/// the rest of the line. A trailing ` *` also matches the bare command only when it is the
/// pattern's one wildcard; where an earlier wildcard rules that out (`rm -?f`), the rule is also
/// written without it, so `rm -rf` and `rm -rf /` are both matched (`Bash(rm -*f)`,
/// `Bash(rm -*f *)`). `?` (one character) becomes `*`, and a backslash is doubled so that it
/// stays literal and a `*` after it stays a wildcard.
fn restrictive_command(source: &Source<'_>, mut words: Vec<String>, out: &mut Conversion) {
    // A final `*` word matched the rest of the line, nothing included: the prefix is the rest.
    if words.last().is_some_and(|word| word == "*") {
        words.pop();
    }
    if words.is_empty() {
        out.emit(source, "Bash".to_string(), "Bash");
        return;
    }
    let wild = words.iter().any(|word| word.contains(['*', '?']));
    let base = words
        .iter()
        .map(|word| word.replace('\\', "\\\\").replace('?', "*"))
        .collect::<Vec<_>>()
        .join(" ");
    let texts = if base.ends_with(":*") {
        // `x:*` at the end means `x` and `x ...` in Claude Code's patterns; one more `*` keeps
        // the older meaning (`x:` and anything after it).
        vec![format!("Bash({base}*)")]
    } else if base.ends_with('*') {
        vec![format!("Bash({base})")]
    } else if wild {
        vec![format!("Bash({base})"), format!("Bash({base} *)")]
    } else {
        vec![format!("Bash({base} *)")]
    };
    if wild {
        out.notes.push(format!(
            "{}: `*` and `?` inside a word match differently in Claude Code, so `{}` can match \
             more",
            source.from,
            texts.join("`, `")
        ));
    }
    for text in texts {
        out.emit(source, text, "Bash");
    }
}

// ---- file tools ----

/// A path pattern in the new grammar, and what was done to it.
struct PathPattern {
    text: String,
    note: Option<String>,
}

fn path_tool(source: &Source<'_>, tool: &str, pattern: &str, out: &mut Conversion) {
    if patternless(pattern) {
        out.emit(source, tool.to_string(), tool);
        return;
    }
    match convert_path(pattern, source.scope, source.kind) {
        Ok(converted) => {
            let text = format!("{tool}({})", converted.text);
            if source.kind == RuleKind::Allow && pattern.starts_with("\\\\") {
                out.hold(source, text, "no allow rule covers a network path");
                return;
            }
            if source.kind == RuleKind::Allow && !plain_allow_path(pattern) {
                out.hold(
                    source,
                    text,
                    "its pattern uses characters whose meaning differs between the two grammars",
                );
                return;
            }
            if source.kind == RuleKind::Allow && !folder_pattern(pattern) {
                out.hold(
                    source,
                    text,
                    "a path pattern in Claude Code also matches everything under what it names, \
                     and a name without `/` matched anywhere before; only a folder pattern ending \
                     in `/**` reads the same in both",
                );
                return;
            }
            if let Some(note) = converted.note {
                out.notes.push(format!("{}: {note}", source.from));
            }
            out.emit(source, text, tool);
        }
        Err(why) => out.inexact(source, format!("{tool}({pattern})"), tool, &why),
    }
}

/// Whether an allow pattern holds only the characters both grammars read alike: letters, digits,
/// `/ \ . _ - + * ~ : @` and space, with no `..` segment.
fn plain_allow_path(pattern: &str) -> bool {
    pattern.chars().all(|c| {
        c.is_alphanumeric()
            || matches!(
                c,
                '/' | '\\' | '.' | '_' | '-' | '+' | '*' | '~' | ':' | '@' | ' '
            )
    }) && !pattern
        .replace('\\', "/")
        .split('/')
        .any(|segment| segment == "..")
}

/// Whether an allow pattern names a folder and everything under it (`src/**`, `C:/work/**`):
/// the one shape Claude Code's patterns, which also match everything under a match, read as the
/// older engine did. A pattern whose last segment names a file (`src/*.rs`, `notes.md`) would
/// also match under a folder of that name, and the text cannot prove there is none; a name
/// without `/` matched anywhere on disk before.
fn folder_pattern(pattern: &str) -> bool {
    let path = pattern.replace('\\', "/");
    let path = path.trim();
    path.contains('/') && path.rsplit('/').next() == Some("**")
}

/// Writes an older path pattern with Claude Code's anchors:
///
/// - a name without `/` matched the file name anywhere: as a deny or ask rule it becomes
///   `//**/name` (any depth, any absolute path); as an allow it stays a name (held, see
///   [`folder_pattern`]);
/// - a pattern starting `**/` stays (the older engine matched it below the working directory);
/// - `~` stays;
/// - an absolute path gains `//` (`C:/x` becomes `//c/x`);
/// - a relative path with a `/` becomes `/path` in an environment's rules, whose `/` anchor is
///   the environment's first folder (what it meant), and stays relative in the user's, whose deny
///   and ask rules then also match below it (stricter only).
fn convert_path(pattern: &str, scope: Scope, kind: RuleKind) -> Result<PathPattern, String> {
    let original = pattern;
    // A network path (`\\server\share`) is read by the rule grammar itself, as written.
    if pattern.starts_with("\\\\") {
        return Ok(PathPattern {
            text: pattern.to_string(),
            note: None,
        });
    }
    if pattern.starts_with("//") {
        return Err(format!(
            "`{original}` is a network path, which this conversion cannot write exactly"
        ));
    }
    let slashed = pattern.replace('\\', "/");
    let path = slashed.trim();
    if path.starts_with('~') && path != "~" && !path.starts_with("~/") {
        return Err(format!(
            "`{original}` names another user's home folder, which this conversion cannot write exactly"
        ));
    }
    let relative_form = path.strip_prefix("./").unwrap_or(path);
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if path == "~" || path.starts_with("~/") || path.starts_with("**/") || path == "**" {
        return Ok(PathPattern {
            text: path.to_string(),
            note: None,
        });
    }
    if drive {
        let letter = path[..1].to_ascii_lowercase();
        let rest = path[2..].trim_start_matches('/');
        let text = if rest.is_empty() {
            format!("//{letter}")
        } else {
            format!("//{letter}/{rest}")
        };
        let note = format!("`{original}` is written `{text}`");
        return Ok(PathPattern {
            text,
            note: Some(note),
        });
    }
    if path.starts_with('/') {
        return Ok(PathPattern {
            text: format!("/{path}"),
            note: None,
        });
    }
    if !relative_form.contains('/') {
        let text = if kind == RuleKind::Allow {
            relative_form.to_string()
        } else {
            format!("//**/{relative_form}")
        };
        return Ok(PathPattern { text, note: None });
    }
    match scope {
        Scope::Environment => Ok(PathPattern {
            text: format!("/{relative_form}"),
            note: Some(format!(
                "relative path `{original}` is anchored to the environment's first folder as \
                 `/{relative_form}`"
            )),
        }),
        Scope::User => Ok(PathPattern {
            text: relative_form.to_string(),
            note: Some(format!(
                "relative path `{original}` stays relative to the working directory; as a deny or \
                 ask rule it now also matches below it"
            )),
        }),
    }
}

// ---- other tools ----

fn web_fetch(source: &Source<'_>, pattern: &str, out: &mut Conversion) {
    if patternless(pattern) {
        out.emit(source, "WebFetch".to_string(), "WebFetch");
        return;
    }
    let host_like = pattern
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '*'));
    if host_like && source.kind != RuleKind::Allow {
        out.emit(source, format!("WebFetch(domain:{pattern})"), "WebFetch");
    } else {
        out.inexact(
            source,
            format!("WebFetch({pattern})"),
            "WebFetch",
            "a pattern on this tool matched no call before, so it is not applied as an allow",
        );
    }
}

/// A tool whose only specifier is a name: `Agent(reviewer)`, or any other tool's own name. A
/// pattern on a tool the older engine never matched by pattern is held as an allow; as a deny or
/// ask it is written when `specifier` is true and widened to the whole tool when it is false.
fn with_argument(
    source: &Source<'_>,
    tool: &str,
    pattern: &str,
    specifier: bool,
    out: &mut Conversion,
) {
    if patternless(pattern) {
        out.emit(source, tool.to_string(), tool);
        return;
    }
    if specifier && source.kind != RuleKind::Allow {
        out.emit(source, format!("{tool}({pattern})"), tool);
    } else {
        out.inexact(
            source,
            format!("{tool}({pattern})"),
            tool,
            "a pattern on this tool matched no call before, so it is not applied as an allow",
        );
    }
}

// ---- precedence ----

/// The pairs where an environment rule used to override a stricter global rule of equal
/// specificity and now loses to it (deny, then ask, then allow, across every scope). Only the
/// clearest case is found: the same tool name, exactly as the older engine matched it (so
/// `write_file` and `edit_file` are two tools), and the same pattern, where no pattern, `*` and
/// `**` are one. Two different patterns of equal specificity can overlap too, which cannot be
/// told without a call.
#[must_use]
pub fn precedence_changes(
    global: &[PermissionRule],
    environment: &[PermissionRule],
) -> Vec<String> {
    let same_pattern = |a: &str, b: &str| {
        let (a, b) = (a.trim(), b.trim());
        a == b || (patternless(a) && patternless(b))
    };
    let overridden = environment.iter().flat_map(|own| {
        global
            .iter()
            .filter(move |other| {
                own.action < other.action
                    && own.tool.trim() == other.tool.trim()
                    && same_pattern(&own.pattern, &other.pattern)
            })
            .map(move |other| {
                format!(
                    "your environment's `{}` used to override your global `{}`; the {} now wins",
                    describe(own),
                    describe(other),
                    action_name(other.action)
                )
            })
    });
    // Each line once, in the order first seen.
    overridden.fold(Vec::new(), |mut lines, line| {
        if !lines.contains(&line) {
            lines.push(line);
        }
        lines
    })
}

// ---- the report ----

/// One scope's saved rules: the user's, or an environment's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeInput {
    /// How the report names the scope (`your rules`, `environment work`).
    pub label: String,
    pub scope: Scope,
    /// The older `rules`.
    pub legacy: Vec<PermissionRule>,
    /// Allow rules already kept for review in the file (`needs_review`).
    pub needs_review: Vec<String>,
    /// The scope's own `allow`, `ask` and `deny` lists in the new shape, as written.
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// The scope's own `additionalDirectories`, as written.
    pub additional_directories: Vec<String>,
}

/// What a repository's files hold, as `imperium-config` reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoryInput {
    /// How the report names the repository (the environment's name).
    pub label: String,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// Allow rules held until the user trusts the repository.
    pub held_allow: Vec<String>,
    /// What `.claude/settings.json` holds that is not used.
    pub ignored: Vec<String>,
    /// Files that were not valid and added nothing.
    pub malformed: Vec<String>,
}

/// Everything the report is made from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportInput {
    /// The user's scope first, then each environment's.
    pub scopes: Vec<ScopeInput>,
    pub repositories: Vec<RepositoryInput>,
    /// Whether the user's file sets `isolation.tier` itself.
    pub isolation_tier_set: bool,
}

/// The conversion of every scope, ready to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    sections: Vec<(String, Vec<String>)>,
    /// How many rules await review or trust, and how many files were not valid: what a banner
    /// shows.
    pub needs_attention: usize,
}

/// The changes to what runs unasked, each with the setting that turns it on. The first three are
/// off until the user turns them on; the others take effect by their own rule.
const UNASKED_CHANGES: [&str; 6] = [
    "the read-only command set runs without a rule: off until you turn on permissions.read_only_commands",
    "a command with a redirect can match an allow rule: off until you turn on permissions.check_redirect_targets",
    "acceptEdits runs mkdir, touch, mv, cp, rm, rmdir and sed -i in scope: off until you turn on permissions.accept_edits_commands",
    "auto mode's built-in approvals: they apply in auto mode only, and narrow your allow rules there",
    "headless runs: every command runs only inside the throwaway sandbox and is denied without one",
    "the starting mode: a new attended session starts in auto once that lands and its conditions hold",
];

/// Builds the report. It lists, in order: each scope's conversion, the rules that await review,
/// precedence changes, each repository's rules, and every change to what runs unasked.
#[must_use]
pub fn report(input: &ReportInput) -> Report {
    let global = input
        .scopes
        .first()
        .filter(|scope| scope.scope == Scope::User)
        .map(|scope| scope.legacy.as_slice())
        .unwrap_or_default();
    let scopes = input
        .scopes
        .iter()
        .map(|scope| scope_section(scope, global));
    let repositories = input.repositories.iter().filter_map(repository_section);
    let (mut sections, needs_attention) = scopes.chain(repositories).fold(
        (Vec::new(), 0),
        |(mut sections, attention), (section, needs)| {
            sections.push(section);
            (sections, attention + needs)
        },
    );
    sections.push((
        "what runs unasked changes".to_string(),
        unasked_changes(input),
    ));
    Report {
        sections,
        needs_attention,
    }
}

/// One scope's section of the report and how many of its rules need attention.
fn scope_section(scope: &ScopeInput, global: &[PermissionRule]) -> ((String, Vec<String>), usize) {
    let conversion = convert_rules(&scope.legacy, scope.scope);
    let converted = [
        ("allow", &conversion.allow),
        ("ask", &conversion.ask),
        ("deny", &conversion.deny),
    ]
    .into_iter()
    .flat_map(|(name, list)| list.iter().map(move |rule| format!("{name} {rule}")));
    let kept = scope
        .needs_review
        .iter()
        .map(|rule| format!("needs review, not applied: {rule} (kept in your file for review)"));
    let (own, own_attention) = own_lists(scope);
    let held = conversion.review.iter().map(|review| {
        format!(
            "needs review, not applied: {} (from {}): {}",
            review.rule, review.from, review.why
        )
    });
    let notes = conversion
        .notes
        .iter()
        .map(|note| format!("changed: {note}"));
    let precedence = (scope.scope == Scope::Environment)
        .then(|| precedence_changes(global, &scope.legacy))
        .into_iter()
        .flatten()
        .map(|line| format!("changed: {line}"));
    let mut lines: Vec<String> = converted
        .chain(kept)
        .chain(own)
        .chain(held)
        .chain(notes)
        .chain(precedence)
        .collect();
    if lines.is_empty() {
        lines.push("nothing to convert".to_string());
    }
    let attention = scope.needs_review.len() + own_attention + conversion.review.len();
    ((scope.label.clone(), lines), attention)
}

/// A repository's section of the report and how many of its files or rules need attention;
/// `None` when it has nothing to report.
fn repository_section(repository: &RepositoryInput) -> Option<((String, Vec<String>), usize)> {
    let lines: Vec<String> = repository
        .ask
        .iter()
        .map(|rule| format!("ask {rule}"))
        .chain(repository.deny.iter().map(|rule| format!("deny {rule}")))
        .chain(repository.held_allow.iter().map(|rule| {
            format!(
                "awaiting trust, not applied: allow {rule} (applies only after you trust this repository for exactly these rules)"
            )
        }))
        .chain(
            repository
                .ignored
                .iter()
                .map(|line| format!("ignored: {line}")),
        )
        .chain(repository.malformed.iter().map(|file| {
            format!("not valid, adds nothing: {file} (its ask and deny rules are not in force)")
        }))
        .collect();
    (!lines.is_empty()).then(|| {
        let attention = repository.held_allow.len() + repository.malformed.len();
        (
            (format!("repository {}", repository.label), lines),
            attention,
        )
    })
}

/// The lines of the "what runs unasked changes" section.
fn unasked_changes(input: &ReportInput) -> Vec<String> {
    let isolation = (!input.isolation_tier_set).then(|| {
        "isolation: isolation.tier is not set, so it moves from policy to os where the OS supports it, with a notice"
            .to_string()
    });
    let awaiting = input
        .repositories
        .iter()
        .filter(|repository| !repository.held_allow.is_empty())
        .map(|repository| {
            format!(
                "repository {}: {} allow rule(s) await your trust",
                repository.label,
                repository.held_allow.len()
            )
        });
    UNASKED_CHANGES
        .iter()
        .map(ToString::to_string)
        .chain(isolation)
        .chain(awaiting)
        .collect()
}

/// Lists a scope's own new-shape lists, each rule read with [`Rule::parse`]: a rule that parses
/// is listed as written (with its warning, if any), one that does not is listed as not valid.
/// Nothing decides a call from these lists yet. Returns the lines and how many need attention.
fn own_lists(scope: &ScopeInput) -> (Vec<String>, usize) {
    let rules = [
        (RuleKind::Allow, "allow", &scope.allow),
        (RuleKind::Ask, "ask", &scope.ask),
        (RuleKind::Deny, "deny", &scope.deny),
    ]
    .into_iter()
    .flat_map(|(kind, name, list)| list.iter().map(move |text| (kind, name, text)))
    .map(|(kind, name, text)| match Rule::parse(text, kind) {
        Ok(rule) => {
            let listed = format!("yours, read but not yet applied: {name} {}", rule.as_str());
            let warning = rule
                .warning()
                .map(|warning| format!("warning: {name} {}: {warning}", rule.as_str()));
            (
                std::iter::once(listed).chain(warning).collect::<Vec<_>>(),
                0,
            )
        }
        Err(error) => (
            vec![format!(
                "not valid, never applied: {name} {} ({error})",
                text.trim()
            )],
            1,
        ),
    });
    let folders = scope.additional_directories.iter().map(|folder| {
        if folder.trim().is_empty() {
            (
                vec!["not valid, never applied: an empty additionalDirectories entry".to_string()],
                1,
            )
        } else {
            (
                vec![format!(
                    "yours, read but not yet applied: additional folder {}",
                    folder.trim()
                )],
                0,
            )
        }
    });
    rules
        .chain(folders)
        .fold((Vec::new(), 0), |(mut lines, attention), (more, needs)| {
            lines.extend(more);
            (lines, attention + needs)
        })
}

impl Report {
    /// The report as text: a heading per section and its lines indented under it.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text =
            String::from("Permissions migration report (dry run: nothing was written)\n");
        for (title, lines) in &self.sections {
            let _ = write!(text, "\n{title}\n");
            for line in lines {
                let _ = writeln!(text, "  {line}");
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(tool: &str, pattern: &str, action: RuleAction) -> PermissionRule {
        PermissionRule {
            tool: tool.into(),
            pattern: pattern.into(),
            action,
        }
    }

    use RuleAction::{Allow, Ask, Deny};

    fn user(rules: &[PermissionRule]) -> Conversion {
        convert_rules(rules, Scope::User)
    }

    fn env(rules: &[PermissionRule]) -> Conversion {
        convert_rules(rules, Scope::Environment)
    }

    fn held(conversion: &Conversion) -> Vec<&str> {
        conversion.review.iter().map(|r| r.rule.as_str()).collect()
    }

    #[test]
    fn a_command_prefix_becomes_a_wildcard_pattern() {
        let out = user(&[
            rule("run_command", "cargo test", Allow),
            rule("run_command", "git *", Allow),
            rule("run_command", "git push", Ask),
            rule("run_command", "rm", Deny),
            rule("run_command", "FOO=1 /usr/bin/git status", Allow),
        ]);
        assert_eq!(
            out.allow,
            ["Bash(cargo test *)", "Bash(git *)", "Bash(git status *)"]
        );
        assert_eq!(out.ask, ["Bash(git push *)"]);
        assert_eq!(out.deny, ["Bash(rm *)"]);
        assert!(out.review.is_empty(), "{:?}", out.review);
    }

    #[test]
    fn a_star_inside_a_word_widens_so_the_allow_is_held() {
        let out = user(&[
            rule("run_command", "npm run test*", Allow),
            rule("run_command", "npm run test*", Ask),
            rule("run_command", "ls ?", Allow),
            rule("run_command", "rm ?", Deny),
        ]);
        assert_eq!(held(&out), ["Bash(npm run test*)", "Bash(ls ?)"]);
        assert!(out.allow.is_empty());
        assert_eq!(out.ask, ["Bash(npm run test*)"]);
        assert_eq!(out.deny, ["Bash(rm *)"]);
        assert!(out.review[0].why.contains("crosses spaces"));
        assert!(out.review[1].why.contains("not a wildcard"));
    }

    #[test]
    fn interpreters_shells_wrappers_runners_and_every_command_are_held_as_allows() {
        let out = user(&[
            rule("run_command", "python", Allow),
            rule("run_command", "bash -c", Allow),
            rule("run_command", "env", Allow),
            rule("run_command", "npx", Allow),
            rule("run_command", "cargo run", Allow),
            rule("run_command", "", Allow),
            rule("run_command", "*", Allow),
            rule("run_command", "python", Deny),
            rule("run_command", "", Ask),
        ]);
        assert_eq!(
            held(&out),
            [
                "Bash(python *)",
                "Bash(bash -c *)",
                "Bash(env *)",
                "Bash(npx *)",
                "Bash(cargo run *)",
                "Bash",
            ]
        );
        assert!(out.allow.is_empty(), "{:?}", out.allow);
        // Deny and ask rules of that shape apply as written.
        assert_eq!(out.deny, ["Bash(python *)"]);
        assert_eq!(out.ask, ["Bash"]);
    }

    #[test]
    fn a_backslash_in_an_allow_is_held() {
        let out = user(&[rule("run_command", "C:\\tools\\x.exe --flag", Allow)]);
        assert_eq!(held(&out), ["Bash(x --flag *)"]);
        assert!(out.review[0].why.contains("backslash"));
    }

    #[test]
    fn file_tool_paths_follow_the_anchors() {
        let out = env(&[
            rule("read_file", ".env", Deny),
            rule("read_file", "**/secrets/**", Deny),
            rule("write_file", "src/**", Allow),
            rule("write_file", "docs/**", Deny),
            rule("edit_file", "C:/work/x", Ask),
            rule("list_dir", "/etc/hosts", Deny),
            rule("read_file", "~/.ssh/**", Deny),
            rule("read_file", "./notes.md", Ask),
            rule("write_file", "", Ask),
        ]);
        assert_eq!(out.allow, ["Edit(/src/**)"]);
        assert_eq!(
            out.deny,
            [
                "Read(//**/.env)",
                "Read(**/secrets/**)",
                "Edit(/docs/**)",
                "Read(//etc/hosts)",
                "Read(~/.ssh/**)",
            ]
        );
        assert_eq!(out.ask, ["Edit(//c/work/x)", "Read(//**/notes.md)", "Edit"]);
        assert!(out.notes.iter().any(|n| n.contains("anchored")));
        assert!(out.review.is_empty());
    }

    #[test]
    fn the_user_scope_keeps_relative_paths_and_says_so() {
        let out = user(&[
            rule("read_file", "build/**", Deny),
            rule("read_file", "out/**", Allow),
        ]);
        assert_eq!(out.deny, ["Read(build/**)"]);
        assert_eq!(out.allow, ["Read(out/**)"]);
        assert_eq!(
            out.notes
                .iter()
                .filter(|note| note.contains("stays relative"))
                .count(),
            2
        );
    }

    #[test]
    fn unusual_allow_paths_are_held_and_unusual_denies_are_not_lost() {
        let out = env(&[
            rule("read_file", "../outside/**", Allow),
            rule("read_file", "src/[a-z]*", Allow),
            rule("read_file", "\\\\server\\share\\x", Allow),
            rule("read_file", "\\\\server\\share\\x", Deny),
        ]);
        assert_eq!(
            held(&out),
            [
                "Read(/../outside/**)",
                "Read(/src/[a-z]*)",
                "Read(\\\\server\\share\\x)"
            ]
        );
        assert!(out.allow.is_empty());
        // The deny keeps the network path as written, which the rule grammar reads itself.
        assert_eq!(out.deny, ["Read(\\\\server\\share\\x)"]);
        // A `//` path cannot be written exactly: the deny is widened to the whole tool.
        let out = env(&[rule("read_file", "//host/share/x", Deny)]);
        assert_eq!(out.deny, ["Read"]);
        assert!(out.notes.iter().any(|n| n.contains("network path")));
    }

    #[test]
    fn a_wildcard_tool_allow_becomes_bare_allows_and_holds_bash() {
        let out = user(&[rule("*", "", Allow)]);
        assert_eq!(
            out.allow,
            [
                "Read",
                "Edit",
                "WebFetch",
                "WebSearch",
                "git_commit",
                "open_pull_request"
            ]
        );
        assert_eq!(held(&out), ["Bash"]);
        assert!(out.notes.iter().any(|n| n.contains("MCP servers need")));
        let out = user(&[rule("*", "", Deny), rule("*", "", Ask)]);
        assert_eq!(out.deny, ["*"]);
        assert_eq!(out.ask, ["*"]);
    }

    #[test]
    fn a_wildcard_tool_with_a_path_becomes_read_and_edit() {
        let out = env(&[
            rule("*", "**/.env", Deny),
            rule("*", "docs/**", Allow),
            rule("*", "git push", Ask),
            rule("*", "/usr/bin/rm", Deny),
            rule("*", "git status", Allow),
        ]);
        // A deny or ask keeps every form the older engine tried: path and command.
        assert_eq!(
            out.deny,
            [
                "Read(**/.env)",
                "Edit(**/.env)",
                "Bash(.env *)",
                "Read(//usr/bin/rm)",
                "Edit(//usr/bin/rm)",
                "Bash(rm *)",
            ]
        );
        assert_eq!(
            out.ask,
            [
                "Read(//**/git push)",
                "Edit(//**/git push)",
                "Bash(git push *)"
            ]
        );
        // An allow keeps only the form its shape suggests, which is narrower.
        assert_eq!(
            out.allow,
            ["Read(/docs/**)", "Edit(/docs/**)", "Bash(git status *)"]
        );
    }

    #[test]
    fn a_deny_with_a_wildcard_inside_a_word_still_reaches_the_rest_of_the_line() {
        let out = user(&[
            rule("run_command", "rm -?f", Deny),
            rule("run_command", "r? *", Ask),
            rule("run_command", "npm:*", Deny),
            rule("run_command", r"del C:\tmp\*", Deny),
        ]);
        assert_eq!(
            out.deny,
            [
                "Bash(rm -*f)",
                "Bash(rm -*f *)",
                "Bash(npm:**)",
                r"Bash(del C:\\tmp\\*)"
            ]
        );
        assert_eq!(out.ask, ["Bash(r*)"]);
    }

    #[test]
    fn an_allow_that_only_listed_or_searched_is_not_widened_to_read() {
        let out = user(&[
            rule("list_dir", "src/**", Allow),
            rule("grep", "", Allow),
            rule("glob", "docs/**", Allow),
            rule("read_file", "src/**", Allow),
            rule("list_dir", "/etc/**", Deny),
        ]);
        assert_eq!(out.allow, ["Read(src/**)"]);
        assert_eq!(held(&out), ["Read(src/**)", "Read", "Read(docs/**)"]);
        assert!(out.review[0].why.contains("file contents"));
        assert_eq!(out.deny, ["Read(//etc/**)"]);
    }

    #[test]
    fn a_name_deny_matches_anywhere_and_a_name_or_file_allow_is_held() {
        let out = user(&[
            rule("read_file", "*.pem", Deny),
            rule("read_file", "notes.md", Allow),
            rule("read_file", "src/*.rs", Allow),
            rule("read_file", "src/", Allow),
            rule("read_file", "src/**", Allow),
        ]);
        assert_eq!(out.deny, ["Read(//**/*.pem)"]);
        assert_eq!(out.allow, ["Read(src/**)"]);
        assert_eq!(
            held(&out),
            ["Read(notes.md)", "Read(src/*.rs)", "Read(src/)"]
        );
        assert!(out.review[0].why.contains("everything under"));
    }

    #[test]
    fn other_tools_carry_over() {
        let out = user(&[
            rule("browser_open", "", Allow),
            rule("git_commit", "", Allow),
            rule("mcp__github__get_issue", "", Allow),
            rule("mcp__github__*", "", Deny),
            rule("spawn_agent", "reviewer", Deny),
            rule("spawn_agent", "reviewer", Allow),
            rule("web_fetch", "docs.rs", Deny),
            rule("web_fetch", "docs.rs", Allow),
            rule("web_search", "", Allow),
        ]);
        assert_eq!(
            out.allow,
            [
                "browser_open",
                "git_commit",
                "mcp__github__get_issue",
                "WebSearch"
            ]
        );
        assert_eq!(
            out.deny,
            [
                "mcp__github__*",
                "Agent(reviewer)",
                "WebFetch(domain:docs.rs)"
            ]
        );
        assert_eq!(held(&out), ["Agent(reviewer)", "WebFetch(docs.rs)"]);
    }

    #[test]
    fn a_tool_name_glob_covers_the_tools_it_matches() {
        let out = user(&[rule("*_file", "", Deny), rule("*_file", "", Allow)]);
        assert_eq!(out.deny, ["Read", "Edit", "*_file"]);
        assert_eq!(out.allow, ["Read", "Edit"]);
        assert_eq!(held(&out), ["*_file"]);
    }

    #[test]
    fn nothing_that_converts_to_an_allow_could_not_be_read_back() {
        // Every converted allow parses as an allow rule: the converter never builds one from a
        // guess, and a text that does not parse is held.
        let rules = [
            rule("run_command", "cargo test", Allow),
            rule("run_command", "(", Allow),
            rule("read_file", "src/**", Allow),
            rule("write_file", "(x", Allow),
            rule("weird name", "", Allow),
        ];
        let out = env(&rules);
        for text in &out.allow {
            assert!(Rule::parse(text, RuleKind::Allow).is_ok(), "{text}");
        }
        assert!(out.allow.contains(&"Bash(cargo test *)".to_string()));
        assert!(!out.review.is_empty());
    }

    #[test]
    fn an_unparseable_deny_is_widened_never_dropped() {
        let out = user(&[
            rule("weird name", "", Deny),
            rule("run_command", "echo (", Ask),
        ]);
        assert_eq!(out.deny, ["*"]);
        assert!(!out.ask.is_empty());
        assert!(!out.notes.is_empty());
    }

    #[test]
    fn an_environment_allow_that_overrode_a_global_deny_is_listed() {
        let global = [
            rule("run_command", "git push", Deny),
            rule("write_file", "", Ask),
        ];
        let environment = [
            rule("run_command", "git push", Allow),
            // Another tool to the older engine: it never overrode the `write_file` rule.
            rule("edit_file", "", Allow),
            // No pattern, `*` and `**` are one.
            rule("write_file", "**", Allow),
            rule("run_command", "git pull", Allow),
        ];
        let lines = precedence_changes(&global, &environment);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("allow run_command \"git push\""));
        assert!(lines[0].contains("deny run_command \"git push\""));
        assert!(lines[0].contains("deny now wins"));
        assert!(lines[1].contains("allow write_file \"**\""));
        assert!(lines[1].contains("ask write_file"));
    }

    #[test]
    fn the_report_lists_the_conversion_and_every_change_to_what_runs_unasked() {
        let input = ReportInput {
            scopes: vec![
                ScopeInput {
                    label: "your rules".into(),
                    scope: Scope::User,
                    legacy: vec![
                        rule("run_command", "cargo test", Allow),
                        rule("run_command", "python", Allow),
                    ],
                    needs_review: vec!["Bash(old *)".into()],
                    allow: vec!["Bash(npm test *)".into()],
                    ask: vec!["Write(src/**)".into()],
                    deny: vec!["Bash(".into()],
                    additional_directories: vec!["~/.rustup".into()],
                },
                ScopeInput {
                    label: "environment work".into(),
                    scope: Scope::Environment,
                    legacy: vec![rule("write_file", "src/**", Deny)],
                    needs_review: Vec::new(),
                    allow: Vec::new(),
                    ask: Vec::new(),
                    deny: Vec::new(),
                    additional_directories: Vec::new(),
                },
            ],
            repositories: vec![RepositoryInput {
                label: "work".into(),
                ask: vec!["Bash(git push *)".into()],
                held_allow: vec!["Bash(npm test)".into()],
                malformed: vec!["/w/.claude/settings.json".into()],
                ..RepositoryInput::default()
            }],
            isolation_tier_set: false,
        };
        let report = report(&input);
        assert_eq!(report.needs_attention, 5);
        let text = report.render();
        for part in [
            "your rules\n  allow Bash(cargo test *)\n",
            "needs review, not applied: Bash(old *) (kept in your file for review)",
            "yours, read but not yet applied: allow Bash(npm test *)",
            "yours, read but not yet applied: ask Write(src/**)",
            "warning: ask Write(src/**): ",
            "not valid, never applied: deny Bash(",
            "yours, read but not yet applied: additional folder ~/.rustup",
            "needs review, not applied: Bash(python *) (from allow run_command \"python\")",
            "environment work\n  deny Edit(/src/**)\n",
            "repository work\n  ask Bash(git push *)\n",
            "awaiting trust, not applied: allow Bash(npm test)",
            "not valid, adds nothing: /w/.claude/settings.json",
            "permissions.read_only_commands",
            "permissions.check_redirect_targets",
            "permissions.accept_edits_commands",
            "headless runs",
            "isolation.tier is not set",
            "repository work: 1 allow rule(s) await your trust",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert!(text.starts_with("Permissions migration report (dry run"));
    }

    /// Both engines on one table: for every older rule, converted alone, and every sample call,
    /// a deny or ask match in the older engine is a match of the converted rules, and an allow
    /// match of the converted rules is an allow match in the older engine.
    ///
    /// Calls use tool names the converted rule covers exactly (`read_file` for a `read_file`
    /// rule); that `Read` also names `list_dir`, `glob` and `grep` is the documented tool
    /// mapping, not a pattern question. Lines with redirects or substitutions are left out: the
    /// older engine refused an allow on them, and in the new evaluation that is the redirect
    /// check's job, not the rule's.
    #[test]
    fn the_converted_rules_never_loosen_a_restriction_or_widen_an_allow() {
        use crate::permissions::{Target, evaluate};
        use crate::rules::{Call, Dialect, PathContext, PathTool, RuleSet, analyse};

        let table = [
            // Commands.
            rule("run_command", "rm", Deny),
            rule("run_command", "rm -?f", Deny),
            rule("run_command", "rm -?f *", Ask),
            rule("run_command", "r? *", Deny),
            rule("run_command", "npm:*", Deny),
            rule("run_command", "/usr/bin/rm", Deny),
            rule("run_command", "git push", Ask),
            rule("run_command", "git *", Allow),
            rule("run_command", "git status", Allow),
            rule("run_command", "cargo test", Allow),
            rule("run_command", "npm run test*", Ask),
            rule("run_command", "npm run test*", Allow),
            // Every tool: a path and a command at once.
            rule("*", "git push", Deny),
            rule("*", "rm -rf /", Deny),
            rule("*", "/usr/bin/rm", Deny),
            rule("*", ".env", Deny),
            rule("*", "**/.env", Ask),
            rule("*", "docs/**", Allow),
            rule("*", "git status", Allow),
            // Paths.
            rule("read_file", ".env", Deny),
            rule("read_file", "*.pem", Ask),
            rule("read_file", "src/**", Allow),
            rule("read_file", "src/*.rs", Allow),
            rule("read_file", "notes.md", Allow),
            rule("read_file", "/work/app/src/**", Allow),
            rule("read_file", "/etc/hosts", Deny),
            rule("read_file", "a/b.txt", Deny),
            rule("write_file", "build/**", Deny),
            rule("edit_file", "/etc/**", Ask),
            // Tools that only list or search: an allow is held, a deny still applies.
            rule("list_dir", "src/**", Allow),
            rule("glob", "docs/**", Allow),
            rule("grep", "", Allow),
            rule("list_dir", "/etc/**", Deny),
        ];
        let lines = [
            "rm",
            "rm x",
            "rm -rf",
            "rm -rf /",
            "rm -f a",
            "/bin/rm -rf x",
            "/usr/bin/rm -f a",
            "RM.EXE x",
            "echo hi; rm -rf x",
            "r",
            "npm:install",
            "git push",
            "git push origin main",
            "make && git push",
            "FOO=1 git push",
            "git status",
            "git status --short",
            "git log",
            "cargo test",
            "cargo test -p x",
            "npm run test",
            "npm run test:unit",
            "npm run testing --watch",
            ".env",
            "cat .env",
            "ls docs",
        ];
        let paths = [
            "/work/app/.env",
            "/work/app/a/b/.env",
            "/other/.env",
            "/.env",
            "/work/app/k.pem",
            "/home/u/k.pem",
            "/work/app/src",
            "/work/app/src/main.rs",
            "/work/app/src/a.rs/inner",
            "/work/app/notes.md",
            "/work/app/notes.md/x",
            "/elsewhere/notes.md",
            "/work/app/build/out",
            "/work/app/x/build/out",
            "/etc/hosts",
            "/etc/ssl/cert",
            "/work/app/a/b.txt",
            "/work/app/docs/x.md",
            "/work/app/git push",
            "/usr/bin/rm",
        ];
        let context = PathContext {
            cwd: "/work/app".into(),
            home: "/home/u".into(),
            anchor: "/work/app".into(),
        };
        let mut failures = Vec::new();
        let (mut restrictions_seen, mut allows_seen) = (0, 0);
        for scope in [Scope::User, Scope::Environment] {
            for old in &table {
                let conversion = convert_rules(std::slice::from_ref(old), scope);
                assert!(
                    !conversion
                        .notes
                        .iter()
                        .any(|note| note.contains("which is wider")),
                    "{} was widened to a whole tool: {:?}",
                    describe(old),
                    conversion.notes
                );
                let mut parsed = Vec::new();
                for (kind, list) in [
                    (RuleKind::Allow, &conversion.allow),
                    (RuleKind::Ask, &conversion.ask),
                    (RuleKind::Deny, &conversion.deny),
                ] {
                    for text in list {
                        parsed.push(Rule::parse(text, kind).unwrap_or_else(|error| {
                            panic!("{text} from {}: {error}", describe(old))
                        }));
                    }
                }
                if old.action == Allow && matches!(old.tool.as_str(), "list_dir" | "glob" | "grep")
                {
                    assert!(
                        !conversion.allow.iter().any(|text| text.starts_with("Read")),
                        "{} became {:?}",
                        describe(old),
                        conversion.allow
                    );
                    assert!(
                        conversion
                            .review
                            .iter()
                            .any(|held| held.why.contains("listing or searching")),
                        "{} was not held",
                        describe(old)
                    );
                }
                let new = RuleSet::new(parsed);
                let kind = kind_of(old.action);
                let one = std::slice::from_ref(old);
                let (global, environment): (&[PermissionRule], &[PermissionRule]) = match scope {
                    Scope::User => (one, &[]),
                    Scope::Environment => (&[], one),
                };
                let mut check = |what: String, old_hit: bool, new_hit: bool| {
                    if old.action == Allow {
                        allows_seen += usize::from(new_hit);
                        if new_hit && !old_hit {
                            failures.push(format!("{scope:?} {}: allows {what}", describe(old)));
                        }
                    } else {
                        restrictions_seen += usize::from(old_hit);
                        if old_hit && !new_hit {
                            failures.push(format!("{scope:?} {}: misses {what}", describe(old)));
                        }
                    }
                };
                for line in lines {
                    let target = Target::Command(line.to_string());
                    let old_hit =
                        evaluate(global, environment, "run_command", &target) == Some(old.action);
                    let analysis = analyse(line, Dialect::Posix);
                    let new_hit = new.matches(kind, &Call::Command(&analysis), &context);
                    check(format!("`{line}`"), old_hit, new_hit);
                }
                for path in paths {
                    let relative = path.strip_prefix("/work/app/").map(str::to_string);
                    for (tool, path_tool) in [
                        ("read_file", PathTool::Read),
                        ("list_dir", PathTool::Read),
                        ("glob", PathTool::Read),
                        ("grep", PathTool::Read),
                        ("write_file", PathTool::Edit),
                        ("edit_file", PathTool::Edit),
                    ] {
                        // Accepted: an allow on `read_file` (contents) becomes `Read`, which
                        // also lists and searches; `write_file` and `edit_file` are one `Edit`.
                        let family = old.action == Allow
                            && ((old.tool == "read_file" && tool != "read_file")
                                || (old.tool == "write_file" && tool == "edit_file")
                                || (old.tool == "edit_file" && tool == "write_file"));
                        if family {
                            continue;
                        }
                        let target = Target::Path {
                            absolute: path.to_string(),
                            relative: relative.clone(),
                        };
                        let old_hit =
                            evaluate(global, environment, tool, &target) == Some(old.action);
                        let call = Call::Path {
                            tool: path_tool,
                            path,
                        };
                        let new_hit = new.matches(kind, &call, &context);
                        check(format!("{tool} {path}"), old_hit, new_hit);
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        // The table exercises both directions.
        assert!(restrictions_seen > 40, "{restrictions_seen}");
        assert!(allows_seen > 10, "{allows_seen}");
    }
}
