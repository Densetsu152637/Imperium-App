//! Claude Code's permission rules: parsing and matching, not yet used by evaluation.
//!
//! A rule is `Tool` or `Tool(specifier)` in an `allow`, `ask` or `deny` list
//! ([`Rule::parse`]). A call is described by a [`Call`] and matched with [`RuleSet::matches`],
//! which answers one question for one list: does any rule of this kind match the call? The
//! order of the lists (deny, then ask, then allow) and the scopes they come from are the
//! evaluator's, not this module's.
//!
//! - [`syntax`][]: tool names, aliases, MCP names and globs, errors.
//! - [`bash`][]: `Bash(...)` patterns and the safe-assignment list.
//! - [`reader`][]: the command-line reader (POSIX and `cmd`), wrappers, launchers, redirects.
//! - [`paths`][]: `Read` and `Edit` patterns, the four anchors, Windows normalisation.
//! - [`domain`][]: `WebFetch(domain:...)`.
//!
//! The matching tables follow Claude Code's documentation
//! (<https://code.claude.com/docs/en/permissions>, read 2026-12-06): "Wildcard patterns",
//! "Compound commands", "Wrappers", "Redirections", "How path patterns match", "WebFetch" and
//! "MCP".

pub mod bash;
pub mod domain;
pub mod paths;
pub mod reader;
pub mod resolved;
pub mod syntax;

pub use paths::{PathContext, normalise_path, normalise_path_for};
pub use reader::{CommandAnalysis, CommandPart, Dialect, Redirect, RedirectKind, analyse};
pub(crate) use syntax::PATH_NAMED_TOOLS;
pub use syntax::{Canonical, Rule, RuleError, Specifier, ToolPattern, canonical_tool};

/// Which list a rule belongs to. It decides how a rule matches, not only how it ranks: an allow
/// rule must cover every part of a compound command, a deny or ask rule any part, and a
/// one-folder relative path pattern is deeper in a deny or ask rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleKind {
    Allow,
    Ask,
    Deny,
}

/// Which file tool a path call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathTool {
    /// `read_file`, `list_dir`, `glob`, `grep`.
    Read,
    /// `write_file`, `edit_file`.
    Edit,
}

/// A tool call, described for matching.
#[derive(Debug, Clone, Copy)]
pub enum Call<'a> {
    /// A command line, read with [`analyse`].
    Command(&'a CommandAnalysis),
    /// A file tool's path, absolute and normalised with [`normalise_path`].
    ///
    /// The caller passes the canonical long path: symbolic links, junctions and reparse points
    /// resolved, and Windows 8.3 short names (`PROGRA~1`) expanded, since this module cannot
    /// tell them from real names. A path that names an alternate data stream (`a.txt:s`) is
    /// never matched by an allow rule, and deny and ask rules match it as the file itself.
    Path { tool: PathTool, path: &'a str },
    /// A path judged under a tool's own name (`syntax::PATH_NAMED_TOOLS`), for the rules that
    /// name the tool; `path` as for [`Call::Path`].
    NamedPath { name: &'a str, path: &'a str },
    /// A fetch of a URL whose host is `host`: the URL parser's host in ASCII (punycode) form,
    /// without userinfo or port.
    Fetch { host: &'a str },
    /// Any other tool. `argument` is what a rule's specifier is matched against (the profile
    /// name of `spawn_agent`).
    Tool {
        name: &'a str,
        argument: Option<&'a str>,
    },
}

impl Call<'_> {
    /// The tool's name as the call carries it, for matching a rule's tool.
    fn tool_name(&self) -> &str {
        match self {
            Call::Command(_) => "Bash",
            Call::Path {
                tool: PathTool::Read,
                ..
            } => "Read",
            Call::Path {
                tool: PathTool::Edit,
                ..
            } => "Edit",
            Call::Fetch { .. } => "WebFetch",
            Call::Tool { name, .. } | Call::NamedPath { name, .. } => name,
        }
    }
}

/// Rules of all three kinds, as read from the configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleSet {
    rules: Vec<Rule>,
}

impl RuleSet {
    #[must_use]
    pub fn new(rules: Vec<Rule>) -> Self {
        Self { rules }
    }

    /// Every rule.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Whether the rules of `kind` match the call.
    ///
    /// For a command: a deny or ask rule matches when it matches any part of the line, nested
    /// parts included, and also an unparseable line's readable parts. An allow rule matches
    /// only a line that was read in full, has at least one command, and has every command
    /// matched by some allow rule (different rules may cover different parts); a bare `Bash`
    /// allow covers any line.
    #[must_use]
    pub fn matches(&self, kind: RuleKind, call: &Call<'_>, context: &PathContext) -> bool {
        let rules = || self.rules.iter().filter(|rule| rule.kind == kind);
        match (kind, call) {
            // A device path (`GLOBALROOT`, `Volume{GUID}`) cannot be read from its text: it asks.
            (RuleKind::Ask, Call::Path { path, .. }) if paths::is_device(path) => true,
            (RuleKind::Allow, Call::Command(analysis)) => {
                if rules().any(|rule| {
                    rule.tool.names("Bash") && matches!(rule.specifier, Specifier::None)
                }) {
                    return true;
                }
                analysis.parseable
                    && analysis.parts.iter().any(|part| !part.embedded)
                    && analysis
                        .parts
                        .iter()
                        .filter(|part| !part.embedded)
                        .all(|part| rules().any(|rule| command_rule_matches(rule, part)))
            }
            _ => rules().any(|rule| rule.matches(call, context)),
        }
    }

    /// Whether a bare-tool deny removes the tool called `name` from the list the model is
    /// given.
    #[must_use]
    pub fn removes_tool(&self, name: &str) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.removes_tool() && rule.tool.names(name))
    }
}

fn command_rule_matches(rule: &Rule, part: &CommandPart) -> bool {
    match &rule.specifier {
        Specifier::Command(pattern) => pattern.matches_part(part, rule.kind),
        _ => false,
    }
}

impl Rule {
    /// Whether this one rule matches the call. For an allow rule and a command this means the
    /// rule alone covers every part; [`RuleSet::matches`] lets several allow rules share a
    /// line.
    #[must_use]
    pub fn matches(&self, call: &Call<'_>, context: &PathContext) -> bool {
        if !self.applies_to(call) {
            return false;
        }
        // What a network or device path names cannot be told from its text: no allow rule
        // covers it.
        if self.kind == RuleKind::Allow
            && matches!(call, Call::Path { path, .. } if paths::is_network_or_device(path))
        {
            return false;
        }
        match (&self.specifier, call) {
            (Specifier::None, _) => true,
            (Specifier::Command(pattern), Call::Command(analysis)) => match self.kind {
                RuleKind::Allow => {
                    analysis.parseable
                        && analysis.parts.iter().any(|part| !part.embedded)
                        && analysis
                            .parts
                            .iter()
                            .filter(|part| !part.embedded)
                            .all(|part| pattern.matches_part(part, self.kind))
                }
                RuleKind::Ask | RuleKind::Deny => analysis
                    .parts
                    .iter()
                    .any(|part| pattern.matches_part(part, self.kind)),
            },
            (Specifier::Path(pattern), Call::Path { path, .. } | Call::NamedPath { path, .. }) => {
                let (file, stream) = paths::strip_streams(path);
                !(stream && self.kind == RuleKind::Allow)
                    && (pattern.matches(&file, context, self.kind)
                        || paths::admin_share_target(&file)
                            .is_some_and(|local| pattern.matches(&local, context, self.kind)))
            }
            (Specifier::Domain(pattern), Call::Fetch { host }) => pattern.matches(host),
            (Specifier::Text(pattern), Call::Tool { argument, .. }) => {
                argument.is_some_and(|text| pattern.matches_text(text))
            }
            _ => false,
        }
    }

    /// Whether the rule's tool is the call's tool. A `Read` deny with a path also covers an
    /// `Edit` of that path.
    fn applies_to(&self, call: &Call<'_>) -> bool {
        if self.tool.names(call.tool_name()) {
            return true;
        }
        self.kind == RuleKind::Deny
            && matches!(self.tool, ToolPattern::Canonical(Canonical::Read))
            && matches!(self.specifier, Specifier::Path(_))
            && matches!(
                call,
                Call::Path {
                    tool: PathTool::Edit,
                    ..
                }
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyse(line: &str) -> CommandAnalysis {
        super::analyse(line, Dialect::Posix)
    }

    fn context() -> PathContext {
        PathContext {
            cwd: "/work/app".into(),
            home: "/home/alice".into(),
            anchor: "/work/app".into(),
        }
    }

    fn set(allow: &[&str], ask: &[&str], deny: &[&str]) -> RuleSet {
        let parse = |texts: &[&str], kind| {
            texts
                .iter()
                .map(|text| Rule::parse(text, kind).unwrap())
                .collect::<Vec<_>>()
        };
        let mut rules = parse(allow, RuleKind::Allow);
        rules.extend(parse(ask, RuleKind::Ask));
        rules.extend(parse(deny, RuleKind::Deny));
        RuleSet::new(rules)
    }

    fn command(rules: &RuleSet, kind: RuleKind, line: &str) -> bool {
        rules.matches(kind, &Call::Command(&analyse(line)), &context())
    }

    fn path(rules: &RuleSet, kind: RuleKind, tool: PathTool, path: &str) -> bool {
        rules.matches(kind, &Call::Path { tool, path }, &context())
    }

    #[test]
    fn several_allow_rules_can_share_a_compound_command() {
        let rules = set(&["Bash(git status)", "Bash(npm test *)"], &[], &[]);
        assert!(command(
            &rules,
            RuleKind::Allow,
            "git status && npm test --all"
        ));
        assert!(!command(
            &rules,
            RuleKind::Allow,
            "git status && npm install"
        ));
        assert!(!command(&rules, RuleKind::Allow, "git status &&"));
        assert!(!command(&rules, RuleKind::Allow, ""));
        // One rule alone does not cover the line.
        let rule = Rule::parse("Bash(git status)", RuleKind::Allow).unwrap();
        assert!(!rule.matches(
            &Call::Command(&analyse("git status && npm test")),
            &context()
        ));
    }

    #[test]
    fn deny_and_ask_match_any_part_even_in_an_unparseable_line() {
        let rules = set(&[], &["Bash(git push *)"], &["Bash(rm *)"]);
        assert!(command(&rules, RuleKind::Deny, "cd /tmp && rm -rf x"));
        assert!(command(&rules, RuleKind::Deny, "echo $(rm -rf x)"));
        assert!(command(&rules, RuleKind::Deny, "rm -rf x &&"));
        assert!(command(&rules, RuleKind::Ask, "make; git push origin main"));
        assert!(!command(&rules, RuleKind::Ask, "make; git status"));
    }

    #[test]
    fn a_bare_bash_allow_covers_any_line_and_a_bare_deny_removes_the_tool() {
        let rules = set(&["Bash"], &[], &["WebFetch", "mcp__*"]);
        assert!(command(&rules, RuleKind::Allow, "anything at all &&"));
        assert!(rules.removes_tool("web_fetch"));
        assert!(rules.removes_tool("mcp__github__get_issue"));
        assert!(!rules.removes_tool("run_command"));
        let rules = set(&[], &[], &["Bash(rm *)"]);
        assert!(!rules.removes_tool("run_command"));
        let rules = set(&[], &["Bash"], &[]);
        assert!(!rules.removes_tool("run_command"));
    }

    #[test]
    fn read_deny_also_blocks_edit_on_the_path() {
        let rules = set(&[], &[], &["Read(./.env)", "Edit(secrets/**)"]);
        for tool in [PathTool::Read, PathTool::Edit] {
            assert!(
                path(&rules, RuleKind::Deny, tool, "/work/app/.env"),
                "{tool:?}"
            );
        }
        assert!(!path(
            &rules,
            RuleKind::Deny,
            PathTool::Read,
            "/work/app/secrets/k"
        ));
        assert!(path(
            &rules,
            RuleKind::Deny,
            PathTool::Edit,
            "/work/app/secrets/k"
        ));
        // An ask or allow Read rule does not reach edits.
        let rules = set(&["Read(src/**)"], &["Read(docs/**)"], &[]);
        assert!(!path(
            &rules,
            RuleKind::Allow,
            PathTool::Edit,
            "/work/app/src/a.rs"
        ));
        assert!(!path(
            &rules,
            RuleKind::Ask,
            PathTool::Edit,
            "/work/app/docs/a.md"
        ));
        assert!(path(
            &rules,
            RuleKind::Allow,
            PathTool::Read,
            "/work/app/src/a.rs"
        ));
        // `Read` covers the read tools by their Imperium names too.
        let rule = Rule::parse("read_file(*.pem)", RuleKind::Deny).unwrap();
        assert!(rule.matches(
            &Call::Path {
                tool: PathTool::Read,
                path: "/work/app/k/a.pem"
            },
            &context()
        ));
    }

    #[test]
    fn webfetch_domains() {
        let rules = set(
            &["WebFetch(domain:docs.rs)"],
            &[],
            &["WebFetch(domain:*.evil.test)"],
        );
        let fetch = |kind, host| rules.matches(kind, &Call::Fetch { host }, &context());
        assert!(fetch(RuleKind::Allow, "docs.rs"));
        assert!(!fetch(RuleKind::Allow, "api.docs.rs"));
        assert!(fetch(RuleKind::Deny, "a.b.evil.test"));
        assert!(!fetch(RuleKind::Deny, "evil.test"));
        let all = set(&["WebFetch"], &[], &[]);
        assert!(all.matches(RuleKind::Allow, &Call::Fetch { host: "x.test" }, &context()));
    }

    #[test]
    fn mcp_calls() {
        let rules = set(
            &["mcp__github__get_*", "mcp__docs"],
            &[],
            &["mcp__github__delete_repo"],
        );
        let call = |name| Call::Tool {
            name,
            argument: None,
        };
        let hit = |kind, name| rules.matches(kind, &call(name), &context());
        assert!(hit(RuleKind::Allow, "mcp__github__get_issue"));
        assert!(!hit(RuleKind::Allow, "mcp__github__create_issue"));
        assert!(hit(RuleKind::Allow, "mcp__docs__search"));
        assert!(hit(RuleKind::Deny, "mcp__github__delete_repo"));
        assert!(!hit(RuleKind::Deny, "mcp__github__delete_repo_x"));
        // A wildcard `*` allow is rejected at parse time, so it never allows anything.
        assert!(Rule::parse("*", RuleKind::Allow).is_err());
    }

    #[test]
    fn agent_and_other_tools_match_their_argument() {
        let rules = set(&["Agent(review*)", "git_commit"], &[], &[]);
        let agent = |argument| Call::Tool {
            name: "spawn_agent",
            argument,
        };
        assert!(rules.matches(RuleKind::Allow, &agent(Some("reviewer")), &context()));
        assert!(!rules.matches(RuleKind::Allow, &agent(Some("builder")), &context()));
        assert!(!rules.matches(RuleKind::Allow, &agent(None), &context()));
        let commit = Call::Tool {
            name: "git_commit",
            argument: None,
        };
        assert!(rules.matches(RuleKind::Allow, &commit, &context()));
    }

    #[test]
    fn a_rule_never_matches_another_kind_of_call() {
        let rules = set(
            &["Bash(ls *)", "Read(src/**)", "WebFetch(domain:a.test)"],
            &[],
            &[],
        );
        let ctx = context();
        assert!(!rules.matches(RuleKind::Allow, &Call::Fetch { host: "ls" }, &ctx));
        assert!(!rules.matches(RuleKind::Allow, &Call::Command(&analyse("cat src/a")), &ctx));
        assert!(!rules.matches(
            RuleKind::Allow,
            &Call::Tool {
                name: "browser_open",
                argument: Some("a.test")
            },
            &ctx
        ));
    }

    #[test]
    fn alternate_data_streams_never_allow_and_still_deny() {
        let rules = set(&["Read(**/*.txt)"], &[], &["Read(.env)"]);
        let hit = |kind, p: &str| path(&rules, kind, PathTool::Read, p);
        assert!(hit(RuleKind::Allow, "/work/app/a.txt"));
        assert!(!hit(RuleKind::Allow, "/work/app/a.txt:hidden"));
        assert!(hit(RuleKind::Deny, "/work/app/.env"));
        assert!(hit(RuleKind::Deny, "/work/app/.env::$DATA"));
        assert!(path(
            &rules,
            RuleKind::Deny,
            PathTool::Edit,
            "/work/app/.env:s"
        ));
    }

    #[test]
    fn a_deny_written_with_a_drive_letter_matches() {
        let rules = set(&[], &[], &[r"Read(C:\Users\a\.ssh\**)"]);
        let ctx = PathContext {
            cwd: "/c/work".into(),
            home: "/c/Users/a".into(),
            anchor: "/c/work".into(),
        };
        let path = normalise_path_for(r"C:\Users\a\.ssh\id_rsa", true);
        assert!(rules.matches(
            RuleKind::Deny,
            &Call::Path {
                tool: PathTool::Read,
                path: &path
            },
            &ctx
        ));
    }

    #[test]
    fn admin_shares_and_device_paths_dodge_neither_deny_nor_ask() {
        let rules = set(&["Read"], &[], &[r"Read(C:\Users\u\.ssh\**)"]);
        let ctx = PathContext {
            cwd: "/c/work".into(),
            home: "/c/Users/u".into(),
            anchor: "/c/work".into(),
        };
        for raw in [
            r"\\localhost\c$\Users\u\.ssh\id_rsa",
            r"\\127.0.0.1\C$\Users\u\.ssh\id_rsa",
            r"\\SOMEHOST\c$\Users\u\.ssh\id_rsa",
            r"\\?\UNC\localhost\c$\Users\u\.ssh\id_rsa",
        ] {
            let path = normalise_path_for(raw, true);
            let call = Call::Path {
                tool: PathTool::Read,
                path: &path,
            };
            assert!(
                rules.matches(RuleKind::Deny, &call, &ctx),
                "{raw} -> {path}"
            );
            assert!(
                !rules.matches(RuleKind::Allow, &call, &ctx),
                "{raw} -> {path}"
            );
        }
        for raw in [
            r"\\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1\Users\u\.ssh\id_rsa",
            r"\\?\Volume{0123-4567}\Users\u\.ssh\id_rsa",
        ] {
            let path = normalise_path_for(raw, true);
            assert!(path.starts_with("//?/"), "{path}");
            let call = Call::Path {
                tool: PathTool::Read,
                path: &path,
            };
            assert!(rules.matches(RuleKind::Ask, &call, &ctx), "{raw}");
            assert!(!rules.matches(RuleKind::Allow, &call, &ctx), "{raw}");
        }
        // An ordinary drive path is untouched by any of this.
        let plain = normalise_path_for(r"\\?\C:\work\a.txt", true);
        let call = Call::Path {
            tool: PathTool::Read,
            path: &plain,
        };
        assert!(rules.matches(RuleKind::Allow, &call, &ctx));
        assert!(!rules.matches(RuleKind::Ask, &call, &ctx));
        assert!(!rules.matches(RuleKind::Deny, &call, &ctx));
    }
}
