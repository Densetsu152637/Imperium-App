//! The allow rules a session leaves out while it is in `auto` mode with version 2 of the
//! classifier (docs/05-tools-and-isolation.md#classifier-version-2): the broad ones, which would
//! let nearly any command run without the classifier. A rule left out decides again as soon as
//! the session leaves `auto`. Deny and ask rules are never left out.

use std::sync::Arc;

use super::{ScopeRules, command_words, over_broad_command, raw_program};
use crate::rules::{Canonical, Rule, RuleKind, RuleSet, Specifier, ToolPattern};

/// Which allow rules decide while a session is in `auto` mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AutoAllowRules {
    /// All of them (version 1).
    #[default]
    All,
    /// The narrow ones: not every command (`Bash`), a wildcard after an interpreter, a shell, a
    /// wrapper or a package manager's `run`, a pattern that starts with a wildcard, or `Agent`.
    Narrow,
    /// The narrow ones that are not for commands (`permissions.auto.classify_all_shell`).
    NoCommands,
}

/// Package managers whose `run` starts whatever script the project's manifest names.
const SCRIPT_RUNNERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];

/// `scope` without the allow rules that `kept` leaves out.
pub(super) fn narrowed(scope: ScopeRules, kept: AutoAllowRules) -> ScopeRules {
    if !scope.rules.rules().iter().any(|rule| left_out(rule, kept)) {
        return scope;
    }
    let rules = scope
        .rules
        .rules()
        .iter()
        .filter(|rule| !left_out(rule, kept))
        .cloned()
        .collect();
    ScopeRules {
        rules: Arc::new(RuleSet::new(rules)),
        ..scope
    }
}

/// Whether `rule` is an allow rule that `kept` leaves out.
fn left_out(rule: &Rule, kept: AutoAllowRules) -> bool {
    if rule.kind() != RuleKind::Allow || kept == AutoAllowRules::All {
        return false;
    }
    match rule.tool() {
        ToolPattern::Canonical(Canonical::Agent) => true,
        ToolPattern::Canonical(Canonical::Bash) => {
            kept == AutoAllowRules::NoCommands
                || matches!(rule.specifier(), Specifier::None)
                || broad_pattern(command_pattern(rule.as_str()))
        }
        _ => false,
    }
}

/// Whether an allow rule from a repository stays inert even when the user trusts it: it lets any
/// command or agent run.
pub(super) fn inert_repository_allow(rule: &Rule) -> bool {
    match rule.tool() {
        ToolPattern::Canonical(Canonical::Agent) => true,
        ToolPattern::Canonical(Canonical::Bash) => {
            matches!(rule.specifier(), Specifier::None)
                || over_broad_command(command_pattern(rule.as_str())).is_some()
        }
        _ => false,
    }
}

/// The text between the parentheses of a `Bash(...)` rule.
fn command_pattern(rule: &str) -> &str {
    rule.split_once('(')
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .unwrap_or_default()
        .trim()
}

/// Whether a command pattern covers commands its text does not show. One without a wildcard names
/// one command, whatever its program; an escaped `\*` counts as a wildcard, on the safe side.
fn broad_pattern(pattern: &str) -> bool {
    if !pattern.contains('*') {
        return false;
    }
    // `Bash(npm run:*)` is `Bash(npm run *)`.
    let pattern = match pattern.strip_suffix(":*") {
        Some(head) => format!("{head} *"),
        None => pattern.to_string(),
    };
    let wild_program = raw_program(&pattern).is_none_or(|program| program.contains('*'));
    if wild_program || over_broad_command(&pattern).is_some() {
        return true;
    }
    let words = command_words(&pattern);
    let word = |at: usize| words.get(at).map(|word| word.to_ascii_lowercase());
    word(0).is_some_and(|program| SCRIPT_RUNNERS.contains(&program.as_str()))
        && word(1).is_some_and(|sub| sub.starts_with("run") || sub.contains('*'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(text: &str, kept: AutoAllowRules) -> bool {
        left_out(&Rule::parse(text, RuleKind::Allow).unwrap(), kept)
    }

    #[test]
    fn broad_allow_rules_are_left_out_and_narrow_ones_are_kept() {
        for text in [
            "Bash",
            "Bash(*)",
            "run_command",
            "Bash(python*)",
            "Bash(python3 *)",
            "Bash(python3.12 *)",
            "Bash(bash -c *)",
            "Bash(timeout *)",
            "Bash(timeout:*)",
            "Bash(* --version)",
            "Bash(npm run *)",
            "Bash(npm run:*)",
            "Bash(pnpm run-script *)",
            "Bash(yarn *)",
            "Bash(npx *)",
            "Agent",
            "Agent(reviewer)",
        ] {
            assert!(left(text, AutoAllowRules::Narrow), "{text}");
        }
        for text in [
            "Bash(cargo test *)",
            "Bash(cargo test:*)",
            "Bash(npm test)",
            "Bash(npm test *)",
            "Bash(npm run build)",
            "Bash(python tools/check.py)",
            "Bash(git status)",
            "Edit(src/**)",
            "WebFetch(domain:docs.rs)",
            "mcp__github__get_*",
        ] {
            assert!(!left(text, AutoAllowRules::Narrow), "{text}");
        }
    }

    #[test]
    fn no_command_rule_is_kept_when_every_command_is_classified() {
        assert!(left("Bash(cargo test *)", AutoAllowRules::NoCommands));
        assert!(left("Bash(git status)", AutoAllowRules::NoCommands));
        assert!(!left("Edit(src/**)", AutoAllowRules::NoCommands));
    }

    #[test]
    fn version_1_leaves_nothing_out_and_deny_and_ask_rules_always_stay() {
        assert!(!left("Bash", AutoAllowRules::All));
        for kind in [RuleKind::Deny, RuleKind::Ask] {
            let rule = Rule::parse("Bash(python *)", kind).unwrap();
            assert!(!left_out(&rule, AutoAllowRules::NoCommands));
        }
    }
}
