//! Rule strings: `Tool` or `Tool(specifier)`, as Claude Code writes them in its `allow`, `ask`
//! and `deny` lists.
//!
//! Claude Code's tool names are canonical: `Bash` is Imperium's `run_command`; `Read` covers
//! `read_file`, `list_dir`, `glob` and `grep`; `Edit` covers `write_file` and `edit_file`
//! (`Write`, `NotebookEdit` and `MultiEdit` are accepted and warn); `WebFetch` is `web_fetch`;
//! `WebSearch` is `web_search`; `Agent(name)` is `spawn_agent` of that profile; MCP tools are
//! `mcp__<server>__<tool>`. Imperium's own names are accepted as aliases, so
//! `run_command(cargo test *)` means `Bash(cargo test *)`. Any other tool keeps its own name.

use std::fmt;

use super::RuleKind;
use super::bash::{CommandPattern, star_match};
use super::domain::DomainPattern;
use super::paths::PathPattern;

/// A tool Claude Code's rules name, as Imperium's tools map onto it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Canonical {
    Bash,
    Read,
    Edit,
    WebFetch,
    WebSearch,
    Agent,
}

impl Canonical {
    /// The name rules use.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bash => "Bash",
            Self::Read => "Read",
            Self::Edit => "Edit",
            Self::WebFetch => "WebFetch",
            Self::WebSearch => "WebSearch",
            Self::Agent => "Agent",
        }
    }
}

/// The canonical tool a name stands for, whether it is Claude Code's name or Imperium's.
#[must_use]
pub fn canonical_tool(name: &str) -> Option<Canonical> {
    Some(match name {
        "Bash" | "run_command" => Canonical::Bash,
        "Read" | "read_file" | "list_dir" | "glob" | "grep" | "Glob" | "Grep" => Canonical::Read,
        "Edit" | "write_file" | "edit_file" | "Write" | "NotebookEdit" | "MultiEdit" => {
            Canonical::Edit
        }
        "WebFetch" | "web_fetch" => Canonical::WebFetch,
        "WebSearch" | "web_search" => Canonical::WebSearch,
        "Agent" | "spawn_agent" => Canonical::Agent,
        _ => return None,
    })
}

/// Tools judged by their own name on a path (the others that take one are `Read` or `Edit`). A
/// deny or ask rule's specifier on one of them is a path pattern.
pub(crate) const PATH_NAMED_TOOLS: [&str; 3] = ["move_file", "move_text", "diagnostics"];

/// Which tools a rule names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolPattern {
    /// One of the canonical tools.
    Canonical(Canonical),
    /// Any other single tool, by its own name (`browser_open`, `git_commit`).
    Named(String),
    /// Tools of one MCP server: `mcp__<server>`, `mcp__<server>__*` (`tool` is `None`), or
    /// `mcp__<server>__<glob>`.
    Mcp {
        server: String,
        tool: Option<String>,
    },
    /// A glob over the whole tool name (`*`, `mcp__*`); deny and ask rules only.
    Glob(String),
}

/// What follows the tool name in parentheses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Specifier {
    /// No specifier: every use of the tool.
    None,
    /// `Bash(...)`.
    Command(CommandPattern),
    /// `Read(...)` and `Edit(...)`.
    Path(PathPattern),
    /// `WebFetch(domain:...)`.
    Domain(DomainPattern),
    /// Any other tool's argument (`Agent(reviewer)`), matched as a wildcard over the whole text.
    Text(CommandPattern),
}

/// Why a rule string was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    /// The string is empty.
    Empty,
    /// The parentheses do not close at the end of the string.
    Unbalanced,
    /// No tool name before the parenthesis, or a name with characters no tool has.
    BadTool(String),
    /// `Tool()`.
    EmptySpecifier,
    /// The specifier is wrong for the tool.
    BadSpecifier { tool: String, message: String },
    /// An allow rule with a tool-name glob that does not start with a literal
    /// `mcp__<server>__`: skipped, it allows nothing.
    UnanchoredAllowGlob(String),
    /// An MCP rule with a specifier: as an allow rule it matches no call, and deny and ask rules
    /// do not take one.
    McpSpecifier(String),
}

impl RuleError {
    /// The rule is well formed but would match nothing (or too much to trust): callers skip it
    /// with a warning and keep reading the file, instead of refusing the file.
    #[must_use]
    pub fn is_inert(&self) -> bool {
        matches!(self, Self::UnanchoredAllowGlob(_) | Self::McpSpecifier(_))
    }
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "the rule is empty"),
            Self::Unbalanced => write!(f, "the rule's parentheses do not close at its end"),
            Self::BadTool(name) => write!(f, "`{name}` is not a tool name"),
            Self::EmptySpecifier => write!(f, "the rule has empty parentheses"),
            Self::BadSpecifier { tool, message } => write!(f, "{tool}: {message}"),
            Self::UnanchoredAllowGlob(name) => write!(
                f,
                "`{name}` is an allow rule with a tool-name glob that does not follow a literal \
                 `mcp__<server>__`; it allows nothing and is skipped"
            ),
            Self::McpSpecifier(name) => write!(
                f,
                "`{name}`: MCP rules take no specifier; it would match no call and is skipped"
            ),
        }
    }
}

impl std::error::Error for RuleError {}

/// One parsed rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub(super) kind: RuleKind,
    pub(super) tool: ToolPattern,
    pub(super) specifier: Specifier,
    raw: String,
    warning: Option<String>,
}

impl Rule {
    /// Parses one entry of an `allow`, `ask` or `deny` list.
    ///
    /// # Errors
    ///
    /// Returns a [`RuleError`] for a malformed rule; see [`RuleError::is_inert`] for the ones a
    /// reader skips and keeps going.
    pub fn parse(text: &str, kind: RuleKind) -> Result<Self, RuleError> {
        let raw = text.trim();
        if raw.is_empty() {
            return Err(RuleError::Empty);
        }
        let (name, specifier) = match raw.find('(') {
            None => (raw, None),
            Some(open) => {
                let inner = raw[open + 1..]
                    .strip_suffix(')')
                    .ok_or(RuleError::Unbalanced)?;
                (raw[..open].trim(), Some(inner))
            }
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '*' | '-' | '.'))
        {
            return Err(RuleError::BadTool(name.to_string()));
        }
        let tool = parse_tool(name, kind)?;
        let specifier = match specifier {
            None => Specifier::None,
            Some(inner) => parse_specifier(name, &tool, kind, inner)?,
        };
        let warning = (matches!(name, "Write" | "NotebookEdit" | "MultiEdit")
            && !matches!(specifier, Specifier::None))
        .then(|| format!("`{name}(path)` rules do not match as written; use `Edit(path)`"));
        Ok(Self {
            kind,
            tool,
            specifier,
            raw: raw.to_string(),
            warning,
        })
    }

    /// Which list the rule belongs to.
    #[must_use]
    pub fn kind(&self) -> RuleKind {
        self.kind
    }

    /// The tools the rule names.
    #[must_use]
    pub fn tool(&self) -> &ToolPattern {
        &self.tool
    }

    /// The rule's specifier.
    #[must_use]
    pub fn specifier(&self) -> &Specifier {
        &self.specifier
    }

    /// The rule as written, trimmed.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// A reason to warn about a rule that parsed.
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// A bare-tool deny (`Bash`, `Bash(*)`, `WebFetch`, `mcp__*`): the tool leaves the list the
    /// model is given, from the next call on.
    #[must_use]
    pub fn removes_tool(&self) -> bool {
        self.kind == RuleKind::Deny && matches!(self.specifier, Specifier::None)
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

fn parse_tool(name: &str, kind: RuleKind) -> Result<ToolPattern, RuleError> {
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, tool) = match rest.split_once("__") {
            Some((server, tool)) => (server, Some(tool)),
            None => (rest, None),
        };
        if server.is_empty() {
            return Err(RuleError::BadTool(name.to_string()));
        }
        if !server.contains('*') {
            let tool = tool.filter(|tool| *tool != "*").map(str::to_string);
            return Ok(ToolPattern::Mcp {
                server: server.to_string(),
                tool,
            });
        }
    }
    if name.contains('*') {
        if kind == RuleKind::Allow {
            return Err(RuleError::UnanchoredAllowGlob(name.to_string()));
        }
        return Ok(ToolPattern::Glob(name.to_string()));
    }
    Ok(canonical_tool(name).map_or_else(
        || ToolPattern::Named(name.to_string()),
        ToolPattern::Canonical,
    ))
}

fn parse_specifier(
    name: &str,
    tool: &ToolPattern,
    kind: RuleKind,
    inner: &str,
) -> Result<Specifier, RuleError> {
    let inner = inner.trim();
    if inner.is_empty() {
        return Err(RuleError::EmptySpecifier);
    }
    let bad = |message: String| RuleError::BadSpecifier {
        tool: name.to_string(),
        message,
    };
    match tool {
        ToolPattern::Mcp { .. } => Err(RuleError::McpSpecifier(name.to_string())),
        ToolPattern::Glob(_) => Err(bad("a tool-name glob takes no specifier".to_string())),
        // `Bash(*)` is `Bash`.
        ToolPattern::Canonical(Canonical::Bash) if inner == "*" => Ok(Specifier::None),
        ToolPattern::Canonical(Canonical::Bash) => CommandPattern::parse(inner)
            .map(Specifier::Command)
            .map_err(bad),
        ToolPattern::Canonical(Canonical::Read | Canonical::Edit) => {
            PathPattern::parse(inner).map(Specifier::Path).map_err(bad)
        }
        ToolPattern::Canonical(Canonical::WebFetch) => DomainPattern::parse(inner)
            .map(Specifier::Domain)
            .map_err(bad),
        // An allow rule keeps matching no call on these, as before.
        ToolPattern::Named(named)
            if kind != RuleKind::Allow
                && inner != "*"
                && PATH_NAMED_TOOLS.contains(&named.as_str()) =>
        {
            PathPattern::parse(inner).map(Specifier::Path).map_err(bad)
        }
        ToolPattern::Canonical(Canonical::WebSearch | Canonical::Agent) | ToolPattern::Named(_) => {
            if inner == "*" {
                Ok(Specifier::None)
            } else {
                CommandPattern::parse(inner)
                    .map(Specifier::Text)
                    .map_err(bad)
            }
        }
    }
}

impl ToolPattern {
    /// Whether the pattern names a tool called `name` (a canonical or Imperium name).
    #[must_use]
    pub fn names(&self, name: &str) -> bool {
        match self {
            Self::Canonical(wanted) => canonical_tool(name) == Some(*wanted),
            Self::Named(wanted) => wanted == name,
            Self::Mcp { server, tool } => {
                let Some(rest) = name
                    .strip_prefix("mcp__")
                    .and_then(|rest| rest.strip_prefix(server.as_str()))
                    .and_then(|rest| rest.strip_prefix("__"))
                else {
                    return false;
                };
                tool.as_deref().is_none_or(|glob| star_match(glob, rest))
            }
            Self::Glob(glob) => {
                let shown: &str = match canonical_tool(name) {
                    Some(canonical) => canonical.name(),
                    None => name,
                };
                star_match(glob, shown) || star_match(glob, name)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str, kind: RuleKind) -> Result<Rule, RuleError> {
        Rule::parse(text, kind)
    }

    #[test]
    fn tool_and_specifier_forms() {
        let rule = parse("Bash(cargo test *)", RuleKind::Allow).unwrap();
        assert_eq!(rule.tool(), &ToolPattern::Canonical(Canonical::Bash));
        assert!(matches!(rule.specifier(), Specifier::Command(_)));
        assert_eq!(rule.as_str(), "Bash(cargo test *)");
        assert_eq!(rule.to_string(), "Bash(cargo test *)");

        for bare in ["Bash", "Bash(*)", "  Bash  "] {
            let rule = parse(bare, RuleKind::Deny).unwrap();
            assert_eq!(rule.specifier(), &Specifier::None, "{bare}");
            assert!(rule.removes_tool(), "{bare}");
        }
        assert!(!parse("Bash(rm *)", RuleKind::Deny).unwrap().removes_tool());
        assert!(!parse("Bash", RuleKind::Allow).unwrap().removes_tool());

        // The command text may hold parentheses.
        let rule = parse("Bash(echo (hi))", RuleKind::Allow).unwrap();
        assert!(matches!(rule.specifier(), Specifier::Command(_)));
    }

    #[test]
    fn imperium_names_are_aliases() {
        for (alias, canonical) in [
            ("run_command", Canonical::Bash),
            ("read_file", Canonical::Read),
            ("list_dir", Canonical::Read),
            ("glob", Canonical::Read),
            ("grep", Canonical::Read),
            ("write_file", Canonical::Edit),
            ("edit_file", Canonical::Edit),
            ("web_fetch", Canonical::WebFetch),
            ("web_search", Canonical::WebSearch),
            ("spawn_agent", Canonical::Agent),
        ] {
            let specifier = if canonical == Canonical::WebFetch {
                "domain:a.test"
            } else {
                "x"
            };
            let rule = parse(&format!("{alias}({specifier})"), RuleKind::Ask).unwrap();
            assert_eq!(rule.tool(), &ToolPattern::Canonical(canonical), "{alias}");
        }
        assert_eq!(
            parse("run_command(cargo test *)", RuleKind::Allow)
                .unwrap()
                .tool(),
            parse("Bash(cargo test *)", RuleKind::Allow).unwrap().tool()
        );
        let rule = parse("browser_open", RuleKind::Ask).unwrap();
        assert_eq!(rule.tool(), &ToolPattern::Named("browser_open".into()));
    }

    #[test]
    fn write_with_a_path_warns() {
        let rule = parse("Write(docs/**)", RuleKind::Deny).unwrap();
        assert_eq!(rule.tool(), &ToolPattern::Canonical(Canonical::Edit));
        assert!(rule.warning().is_some());
        assert!(parse("Write", RuleKind::Deny).unwrap().warning().is_none());
        assert!(
            parse("Edit(docs/**)", RuleKind::Deny)
                .unwrap()
                .warning()
                .is_none()
        );
    }

    #[test]
    fn mcp_names_and_globs() {
        for text in ["mcp__github", "mcp__github__*"] {
            let rule = parse(text, RuleKind::Allow).unwrap();
            assert_eq!(
                rule.tool(),
                &ToolPattern::Mcp {
                    server: "github".into(),
                    tool: None
                },
                "{text}"
            );
        }
        let rule = parse("mcp__github__get_*", RuleKind::Allow).unwrap();
        assert!(rule.tool().names("mcp__github__get_issue"));
        assert!(!rule.tool().names("mcp__github__create_issue"));
        assert!(!rule.tool().names("mcp__githubx__get_issue"));
        assert!(!rule.tool().names("mcp__other__get_issue"));
        let one = parse("mcp__github__get_issue", RuleKind::Allow).unwrap();
        assert!(one.tool().names("mcp__github__get_issue"));
        assert!(!one.tool().names("mcp__github__get_issues"));
        // A server name that holds `__` needs the `mcp__<server>__*` form: the bare name is read
        // as server `reports` and tool `v2`.
        let bare = parse("mcp__reports__v2", RuleKind::Deny).unwrap();
        assert!(bare.tool().names("mcp__reports__v2"));
        assert!(!bare.tool().names("mcp__reports__v2__list"));
    }

    #[test]
    fn tool_name_globs_are_deny_and_ask_only() {
        for text in ["*", "mcp__*", "B*"] {
            for kind in [RuleKind::Deny, RuleKind::Ask] {
                assert!(
                    matches!(parse(text, kind).unwrap().tool(), ToolPattern::Glob(_)),
                    "{text}"
                );
            }
            let error = parse(text, RuleKind::Allow).unwrap_err();
            assert!(matches!(error, RuleError::UnanchoredAllowGlob(_)), "{text}");
            assert!(error.is_inert());
        }
        let any = parse("*", RuleKind::Deny).unwrap();
        assert!(any.tool().names("run_command"));
        assert!(any.tool().names("anything"));
        let mcp = parse("mcp__*", RuleKind::Deny).unwrap();
        assert!(mcp.tool().names("mcp__a__b"));
        assert!(!mcp.tool().names("Bash"));
        let b = parse("B*", RuleKind::Ask).unwrap();
        assert!(b.tool().names("run_command"));
        assert!(b.tool().names("Bash"));
        assert!(!b.tool().names("web_fetch"));
        // A glob in the server segment is not anchored either.
        assert!(parse("mcp__git*__x", RuleKind::Allow).is_err());
        assert!(parse("mcp__git*__x", RuleKind::Deny).is_ok());
    }

    #[test]
    fn mcp_rules_take_no_specifier() {
        let error = parse("mcp__github__get_issue(123)", RuleKind::Allow).unwrap_err();
        assert!(matches!(error, RuleError::McpSpecifier(_)));
        assert!(error.is_inert());
    }

    #[test]
    fn webfetch_needs_a_domain() {
        assert!(matches!(
            parse("WebFetch(domain:example.com)", RuleKind::Allow)
                .unwrap()
                .specifier(),
            Specifier::Domain(_)
        ));
        assert!(matches!(
            parse("WebFetch(example.com)", RuleKind::Allow),
            Err(RuleError::BadSpecifier { .. })
        ));
        let everything = parse("WebFetch(domain:*)", RuleKind::Deny).unwrap();
        assert!(matches!(everything.specifier(), Specifier::Domain(_)));
        // `WebFetch(domain:*)` is a domain rule, not the bare tool.
        assert!(
            !parse("WebFetch(domain:*)", RuleKind::Deny)
                .unwrap()
                .removes_tool()
        );
    }

    #[test]
    fn agent_takes_a_profile_name() {
        let rule = parse("Agent(reviewer)", RuleKind::Allow).unwrap();
        assert!(matches!(rule.specifier(), Specifier::Text(_)));
        assert!(parse("Agent", RuleKind::Deny).unwrap().removes_tool());
    }

    #[test]
    fn malformed_rules_are_errors() {
        assert_eq!(parse("", RuleKind::Allow), Err(RuleError::Empty));
        assert_eq!(parse("   ", RuleKind::Allow), Err(RuleError::Empty));
        for text in ["Bash(ls", "Bash(ls) x", "Bash(ls))x"] {
            assert!(parse(text, RuleKind::Allow).is_err(), "{text}");
        }
        assert_eq!(
            parse("Bash(ls", RuleKind::Allow),
            Err(RuleError::Unbalanced)
        );
        assert_eq!(
            parse("(ls)", RuleKind::Allow),
            Err(RuleError::BadTool(String::new()))
        );
        assert_eq!(
            parse("Bash()", RuleKind::Allow),
            Err(RuleError::EmptySpecifier)
        );
        assert_eq!(
            parse("Bash(  )", RuleKind::Allow),
            Err(RuleError::EmptySpecifier)
        );
        assert!(matches!(
            parse("Ba sh(ls)", RuleKind::Allow),
            Err(RuleError::BadTool(_))
        ));
        assert!(matches!(
            parse("Read()", RuleKind::Deny),
            Err(RuleError::EmptySpecifier)
        ));
        assert!(!RuleError::Empty.is_inert());
        assert!(!RuleError::Unbalanced.to_string().is_empty());
    }
}
