// The built-in problems of a buffer (66/E10a), with no language server: what `lang.check` finds in
// JSON, TOML and package.json, else the syntax errors of the parsed text. Messages are untrusted
// and are only ever shown as text.

import { syntaxTree } from "@codemirror/language";
import type { Diagnostic } from "@codemirror/lint";
import type { EditorState, Text } from "@codemirror/state";
import type { LangCheckResult, LangDiagnostic } from "@imperium/protocol";

/** Asks the daemon to check a text; the caller supplies the connection. */
export type Check = (path: string, text: string) => Promise<LangCheckResult>;

const MAX_PROBLEMS = 100;

/** A line and column, both from 0, as an offset inside the document. */
function offset(doc: Text, line: number, column: number): number {
  if (line >= doc.lines) return doc.length;
  const at = doc.line(line + 1);
  return Math.min(at.from + column, at.to);
}

export function fromDaemon(doc: Text, found: readonly LangDiagnostic[]): Diagnostic[] {
  return found.slice(0, MAX_PROBLEMS).map((problem) => {
    const from = offset(doc, problem.line, problem.column);
    const to = Math.max(from, offset(doc, problem.end_line, problem.end_column));
    return { from, to, severity: problem.severity, message: problem.message, source: problem.source };
  });
}

/** The parser's error nodes, one for each line at most. */
export function syntaxErrors(state: EditorState): Diagnostic[] {
  const found: Diagnostic[] = [];
  let lastLine = 0;
  syntaxTree(state).iterate({
    enter: (node) => {
      if (found.length >= MAX_PROBLEMS) return false;
      if (!node.type.isError) return true;
      const line = state.doc.lineAt(node.from).number;
      if (line !== lastLine) {
        const to = Math.max(node.to, Math.min(node.from + 1, state.doc.length));
        found.push({ from: node.from, to, severity: "error", message: "Syntax error.", source: "syntax" });
        lastLine = line;
      }
      return false;
    },
  });
  return found;
}

/** The daemon's findings, or the syntax errors when it has none or cannot be asked. */
export async function problemsOf(state: EditorState, path: string, check: Check | undefined): Promise<Diagnostic[]> {
  if (check) {
    try {
      const { diagnostics } = await check(path, state.doc.toString());
      if (diagnostics.length > 0) return fromDaemon(state.doc, diagnostics);
    } catch {
      // Too large, or not connected: the syntax errors still show.
    }
  }
  return syntaxErrors(state);
}
