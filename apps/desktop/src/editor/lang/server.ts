// The pure parts of the editor's language-server client (66/E11). Everything a server sends is
// untrusted: positions are clamped to the buffer, edits outside it are dropped and text is text.

import type { Diagnostic } from "@codemirror/lint";
import type { ChangeSet, Text } from "@codemirror/state";
import type { LangDiagnostic } from "@imperium/protocol";

/** How long typing must stop before a change is sent. */
export const debounceMs = (lines: number): number => (lines < 1000 ? 150 : lines < 50_000 ? 500 : 800);

/** A path as a key: one separator, and no case where the file system has none (a drive letter). */
export function pathKey(path: string): string {
  const slashed = path.replace(/^\\\\\?\\/, "").replace(/\\/g, "/");
  return /^[a-z]:/i.test(slashed) ? slashed.toLowerCase() : slashed;
}

/** A line and column from 0 as an offset, or null when the line is not in the document. */
export function offsetIn(doc: Text, line: number, column: number): number | null {
  if (!Number.isInteger(line) || !Number.isInteger(column) || line < 0 || column < 0 || line >= doc.lines) return null;
  const at = doc.line(line + 1);
  return Math.min(at.from + column, at.to);
}

const MAX_PROBLEMS = 200;

/** The server's list for the text it saw, moved past what was typed since. */
export function mapDiagnostics(sent: Text, since: ChangeSet, found: readonly LangDiagnostic[], stale: boolean): Diagnostic[] {
  return found.slice(0, MAX_PROBLEMS).map((problem) => {
    const start = offsetIn(sent, problem.line, problem.column) ?? sent.length;
    const end = Math.max(start, offsetIn(sent, problem.end_line, problem.end_column) ?? sent.length);
    const from = since.mapPos(start, 1);
    return {
      from,
      to: Math.max(from, since.mapPos(end, -1)),
      severity: problem.severity,
      message: problem.message,
      source: stale ? "stale" : problem.source,
    };
  });
}

/**
 * An LSP snippet as a CodeMirror template: `$1`, `${1:name}` and `${1|a,b|}` become fields (`$0`
 * last), everything else stays literal text.
 */
export function snippetTemplate(snippet: string): string {
  const field = (number: string, name = "") => `\${${number === "0" ? 999 : number}${name ? `:${name.replace(/[{}]/g, "")}` : ""}}`;
  return snippet.replace(
    /\\([$}\\,|])|\$(\d+)|\$\{(\d+)(?::([^{}]*)|\|([^,|}]*)[^}]*\|)?\}|([$#])\{/g,
    (_, escaped, bare, number, name, choice, sigil) => {
      if (escaped !== undefined) return escaped;
      if (bare !== undefined) return field(bare);
      if (number !== undefined) return field(number, name ?? choice);
      return `${sigil}\\{`;
    },
  );
}

type Position = { line?: number; character?: number };
type Range = { start?: Position; end?: Position };
export type TextEdit = { range?: Range; insert?: Range; newText?: string };

/** An edit's offsets in `doc`, or null when any part of it lies outside. */
export function editIn(doc: Text, edit: unknown): { from: number; to: number; insert: string } | null {
  const { range, insert, newText } = (edit ?? {}) as TextEdit;
  const where = range ?? insert;
  if (typeof newText !== "string" || !where) return null;
  const from = offsetIn(doc, where.start?.line ?? -1, where.start?.character ?? -1);
  const to = offsetIn(doc, where.end?.line ?? -1, where.end?.character ?? -1);
  return from === null || to === null || to < from ? null : { from, to, insert: newText };
}

export type Item = {
  label: string;
  detail?: string;
  documentation?: string;
  insert: string;
  snippet: boolean;
  edit: unknown;
  additional: unknown[];
};

const MAX_ITEMS = 500;

export function markdownOf(content: unknown): string {
  if (typeof content === "string") return content;
  if (Array.isArray(content)) return content.map(markdownOf).filter(Boolean).join("\n\n");
  if (typeof content !== "object" || content === null) return "";
  const { value, language } = content as { value?: unknown; language?: unknown };
  if (typeof value !== "string") return "";
  return typeof language === "string" ? "```\n" + value + "\n```" : value;
}

/** The items of a completion answer (a list or a bare array). */
export function completionItems(result: unknown): Item[] {
  const list = Array.isArray(result) ? result : (result as { items?: unknown })?.items;
  if (!Array.isArray(list)) return [];
  return list.slice(0, MAX_ITEMS).flatMap((raw) => {
    const item = (raw ?? {}) as Record<string, unknown>;
    if (typeof item.label !== "string" || item.label === "") return [];
    const edit = item.textEdit;
    const text = (edit as TextEdit | undefined)?.newText ?? item.insertText ?? item.label;
    return [
      {
        label: item.label,
        detail: typeof item.detail === "string" ? item.detail : undefined,
        documentation: markdownOf(item.documentation) || undefined,
        insert: typeof text === "string" ? text : item.label,
        snippet: item.insertTextFormat === 2,
        edit,
        additional: Array.isArray(item.additionalTextEdits) ? item.additionalTextEdits : [],
      },
    ];
  });
}

const LANGUAGES: Record<string, string> = {
  rs: "rust", py: "python", pyi: "python", go: "go",
  ts: "typescript", tsx: "typescript", js: "typescript", jsx: "typescript", mjs: "typescript", cjs: "typescript",
  c: "cpp", h: "cpp", cc: "cpp", cpp: "cpp", hpp: "cpp",
};

/** The `editor.lang.<language>` a file's settings are under. */
export const languageOf = (name: string): string | null => LANGUAGES[name.slice(name.lastIndexOf(".") + 1).toLowerCase()] ?? null;

export type LangSettings = { enabled: boolean; lintOn: "type" | "save"; semantic: "theme" | "on" | "off" };

/** From `config.describe`; anything unreadable leaves the servers off. */
export function langSettings(entries: readonly { key: string; value: unknown; source: string }[], name: string): LangSettings {
  const value = (key: string) => entries.find((entry) => entry.key === key);
  const lint = value(`editor.lang.${languageOf(name)}.lint_on`);
  const semantic = value("editor.semantic_highlighting")?.value;
  return {
    semantic: semantic === "on" || semantic === "off" ? semantic : "theme",
    enabled: value("editor.lang.enabled")?.value === true,
    // Only the user's own layer may choose.
    lintOn: lint?.value === "save" && lint.source === "user" ? "save" : "type",
  };
}
