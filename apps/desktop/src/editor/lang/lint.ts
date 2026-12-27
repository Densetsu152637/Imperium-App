// The lint view of a file (66/E10a): squiggles, gutter marks and the problem list.

import { linter, lintGutter, type Diagnostic } from "@codemirror/lint";
import type { Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";

import { problemsOf, type Check } from "./builtinChecks.ts";
import { problemKeys } from "./problems.ts";

/** How long typing must stop before the text is checked. */
const DELAY_MS = 500;

const underline = (colour: string) => ({ backgroundImage: "none", textDecoration: `underline wavy var(${colour})` });

const colours = EditorView.theme({
  ".cm-lintRange-error": underline("--diag-error"),
  ".cm-lintRange-warning": underline("--diag-warning"),
  ".cm-lintRange-info": underline("--diag-info"),
  ".cm-lintRange-hint": underline("--diag-hint"),
  ".cm-diagnostic-error": { borderLeftColor: "var(--diag-error)" },
  ".cm-diagnostic-warning": { borderLeftColor: "var(--diag-warning)" },
  ".cm-diagnostic-info": { borderLeftColor: "var(--diag-info)" },
  ".cm-diagnostic-hint": { borderLeftColor: "var(--diag-hint)" },
});

export function lintView(path: string, check: Check | undefined, server?: () => Diagnostic[] | null): Extension {
  // A running server's list replaces the built-in checks.
  return [linter((view) => server?.() ?? problemsOf(view.state, path, check), { delay: DELAY_MS }), lintGutter(), problemKeys, colours];
}
