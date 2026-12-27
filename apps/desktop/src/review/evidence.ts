// What a session's history proves about its work: the checks it ran, the screenshots it took and
// the order to read its changes in. Pure; the pull request body is the user's to edit.

import type { AgentEvent } from "@imperium/protocol";

export type CheckStatus = "passed" | "failed" | "stale" | "not run";
export interface Check {
  command: string;
  status: CheckStatus;
  /** The exit code; absent for a check that did not run to an end. */
  code?: number;
}
export interface Shots {
  first: string | null;
  last: string | null;
}
export interface ChangedFile {
  path: string;
  lines: number;
}

const KNOWN = /(?:^|&&|;|\|)\s*(cargo (?:test|clippy|fmt|build)|(?:pnpm|npm|yarn)(?: run)? (?:test|lint|typecheck|build)|pytest|go test|make test)\b/;
const EDITS = ["write_file", "edit_file"];
const UI = /\.(tsx|jsx|vue|svelte|css|scss|html)$/i;

/**
 * The checks the session ran, the last run of each command, in the order first run. A denied or
 * background call is not run; a run before the last file edit is stale.
 */
export function sessionChecks(history: AgentEvent[]): Check[] {
  const started = new Map<string, string>();
  const checks = new Map<string, Check & { at: number }>();
  let lastEdit = -1;
  history.forEach(({ agent_id, event }, at) => {
    if (event.type === "tool_started") {
      const found = event.tool === "run_command" ? /^run `([\s\S]*)`( in the background)?$/.exec(event.summary) : null;
      const command = found?.[1];
      if (command !== undefined && KNOWN.test(command)) {
        started.set(`${agent_id}/${event.call_id}`, command);
        if (found?.[2] && !checks.has(command)) checks.set(command, { command, status: "not run", at });
      }
      if (EDITS.includes(event.tool)) lastEdit = at;
    } else if (event.type === "tool_finished") {
      const command = started.get(`${agent_id}/${event.call_id}`);
      if (command === undefined) return;
      const code = /^exit code (-?\d+)/.exec(event.output)?.[1];
      if (code !== undefined) {
        checks.set(command, { command, code: Number(code), status: Number(code) === 0 ? "passed" : "failed", at });
      } else if (!checks.has(command)) {
        checks.set(command, { command, status: "not run", at });
      }
    }
  });
  return [...checks.values()].map(({ at, ...check }) => (check.status !== "not run" && at < lastEdit ? { ...check, status: "stale" } : check));
}

/** The checks the changed files call for, with "not run" for each the session never ran. */
export function withExpected(checks: Check[], paths: string[]): Check[] {
  const expected: [string, RegExp][] = [];
  if (paths.some((path) => /\.rs$|(^|\/)Cargo\.toml$/.test(path))) {
    for (const name of ["test", "clippy", "fmt"]) expected.push([`cargo ${name}`, new RegExp(`cargo ${name}\\b`)]);
  }
  if (paths.some((path) => /\.(ts|tsx|js|jsx)$|(^|\/)package\.json$/.test(path))) {
    for (const name of ["test", "lint", "typecheck"]) expected.push([`${name} script`, new RegExp(`(pnpm|npm|yarn)( run)? ${name}\\b`)]);
  }
  const missing = expected.filter(([, ran]) => !checks.some((check) => ran.test(check.command)));
  return [...checks, ...missing.map(([command]): Check => ({ command, status: "not run" }))];
}

/** The first and last browser screenshot (base64 JPEG), when the changes touch UI files. */
export function screenshots(history: AgentEvent[], paths: string[]): Shots | null {
  if (!paths.some((path) => UI.test(path))) return null;
  const all = history.flatMap(({ event }) => (event.type === "browser_view" && event.screenshot ? [event.screenshot] : []));
  return { first: all[0] ?? null, last: all[all.length - 1] ?? null };
}

const SENSITIVE = /permission|secret|auth|sandbox|migrat|(^|\/)\.github\/|(^|\/)ci(\/|\.)/i;
const LOW = /(^|\/)(tests?|docs|generated|snapshots)\/|\.(test|spec)\.[a-z]+$|_tests?\.(rs|py|go)$|\.(md|lock)$/i;

/** The files in reading order: sensitive paths, then by changed lines; tests, docs and generated files last. */
export function readingGuide(files: ChangedFile[]): ChangedFile[] {
  const rank = (file: ChangedFile) => (SENSITIVE.test(file.path) ? 0 : LOW.test(file.path) ? 2 : 1);
  return [...files].sort((a, b) => rank(a) - rank(b) || b.lines - a.lines || a.path.localeCompare(b.path));
}

/** `text` in a fenced block it cannot break out of; nothing inside can mention a user. */
function fenced(text: string): string {
  const longest = Math.max(2, ...(text.match(/`+/g) ?? []).map((run) => run.length));
  const fence = "`".repeat(longest + 1);
  return `${fence}text\n${text}\n${fence}`;
}

const oneLine = (text: string) => text.replace(/[\r\n]+/g, " ");

/** The text added to a pull request body. Screenshots stay in the app. */
export function evidenceText(checks: Check[], files: ChangedFile[]): string {
  const ran = checks.map((check) => `${check.status}${check.code === undefined ? "" : ` (exit ${check.code})`}: ${oneLine(check.command)}`);
  const order = readingGuide(files).map((file, index) => `${index + 1}. ${oneLine(file.path)} (${file.lines} lines)`);
  return [
    "## Checks",
    ran.length ? fenced(ran.join("\n")) : "No checks were run.",
    "## Reading order",
    order.length ? fenced(order.join("\n")) : "No changed files.",
  ].join("\n\n");
}
