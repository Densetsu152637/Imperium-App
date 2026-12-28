// Permission rules as Claude Code strings, by scope: the checks made before a save and the
// states the permissions page shows. The daemon's own checks decide; these only say why a line
// is refused before it is sent. Pure, so tests can load it without a DOM.

import type { BlockedCall, PermissionRule, RuleAction, ScopedRules } from "@imperium/protocol";

export type RuleLists = { allow: string[]; ask: string[]; deny: string[] };

export const ACTIONS: readonly RuleAction[] = ["allow", "ask", "deny"];

/** One rule per line; blank lines are dropped. */
export const parseLines = (text: string): string[] =>
  text
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "");

/**
 * Claude Code's tool names. An environment's rules are stored by Imperium's own tool names, so one
 * of these there would match nothing: a deny that silently does nothing.
 */
const CLAUDE_TOOLS = new Set(["Bash", "Read", "Edit", "MultiEdit", "Write", "Glob", "Grep", "WebFetch", "WebSearch"]);

/** Why `line` cannot be a rule of this scope, or null. */
export function invalidReason(line: string, scope: "user" | "environment"): string | null {
  const open = line.indexOf("(");
  const tool = (open < 0 ? line : line.slice(0, open)).trim();
  if (!tool) return "a rule needs a tool name";
  if (/\s/.test(tool)) return `"${tool}" is not a tool name; write a pattern in parentheses, as Tool(pattern)`;
  if (open < 0 && line.includes(")")) return "it has no opening parenthesis";
  if (open >= 0 && !line.endsWith(")")) return "it has no closing parenthesis";
  if (scope === "environment" && CLAUDE_TOOLS.has(tool)) {
    return `an environment's rules use Imperium's tool names, such as run_command(cargo test) or read_file(src/**), not ${tool}`;
  }
  return null;
}

/** The refused lines of the lists, each with its reason. */
export const refusals = (lists: RuleLists, scope: "user" | "environment"): string[] =>
  ACTIONS.flatMap((action) =>
    lists[action].flatMap((line) => {
      const reason = invalidReason(line, scope);
      return reason ? [`${action} "${line}": ${reason}`] : [];
    }),
  );

/** An environment's rules as strings, the daemon's own form (`tool` or `tool(pattern)`). */
export function listsOfRules(rules: PermissionRule[]): RuleLists {
  const of = (action: RuleAction) =>
    rules.filter((rule) => rule.action === action).map((rule) => (rule.pattern ? `${rule.tool}(${rule.pattern})` : rule.tool));
  return { allow: of("allow"), ask: of("ask"), deny: of("deny") };
}

/** The reverse, for lists that `refusals` passed; deny last so it wins over the same rule. */
export const rulesOfLists = (lists: RuleLists): PermissionRule[] =>
  ACTIONS.flatMap((action) =>
    lists[action].map((line) => {
      const open = line.indexOf("(");
      return open < 0
        ? { action, tool: line.trim(), pattern: "" }
        : { action, tool: line.slice(0, open).trim(), pattern: line.slice(open + 1, -1) };
    }),
  );

export const sameLists = (a: RuleLists, b: RuleLists): boolean =>
  ACTIONS.every((action) => a[action].length === b[action].length && a[action].every((line, i) => line === b[action][i]));

/** A repository's rules, read-only, with whether each does anything: its allow rules wait for trust. */
export function repositoryRows(scope: ScopedRules): { action: RuleAction; rule: string; state: string }[] {
  const rows = (action: RuleAction, list: string[], state: string) => list.map((rule) => ({ action, rule, state }));
  return [
    ...rows("allow", scope.allow, "Trusted"),
    ...rows("allow", scope.held, "Not trusted: does nothing"),
    ...rows("ask", scope.ask, "Applies"),
    ...rows("deny", scope.deny, "Applies"),
  ];
}

/** Where a blocked call's approval is: one approval per call, so it retries at most once. */
export type Approval = "sending" | "approved" | "gone";

export const canApprove = (approvals: Record<string, Approval>, block: Pick<BlockedCall, "id">): boolean =>
  approvals[block.id] === undefined;

export const approvalLabel = (approval: Approval | undefined): string =>
  approval === "sending"
    ? "Approving…"
    : approval === "approved"
      ? "Approved for one retry"
      : approval === "gone"
        ? "No longer waiting"
        : "Approve once";
