// Moving between problems: F8 to the next, Shift-F8 to the previous, Mod-Shift-m for the list.

import { lintKeymap, nextDiagnostic, previousDiagnostic } from "@codemirror/lint";
import { keymap } from "@codemirror/view";

export const problemKeys = keymap.of([
  { key: "F8", run: nextDiagnostic, shift: previousDiagnostic },
  ...lintKeymap,
]);
