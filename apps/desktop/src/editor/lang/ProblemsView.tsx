// The Problems view (66/E11): the servers' problems by file; a row opens the file at its line.
// Paths and messages come from the project and its servers: plain text only.

import { useSyncExternalStore } from "react";

import { allPublished, subscribeProblems } from "./problemStore.ts";
import { placeIn, type Root } from "./places.ts";

const SHOWN = 20;

export function ProblemsView({ roots, open }: { roots: readonly Root[]; open: (root: number, path: string, line: number) => void }) {
  const files = useSyncExternalStore(subscribeProblems, allPublished);
  // A file outside the session's folders is not listed.
  const placed = files.flatMap((file) => {
    const place = placeIn(roots, file.path);
    return place ? [{ file, place }] : [];
  });
  if (placed.length === 0) return null;
  return (
    <details className="lang-problems">
      <summary>Problems ({placed.reduce((sum, { file }) => sum + file.diagnostics.length, 0)})</summary>
      {placed.map(({ file, place }) => (
        <ul key={file.path} aria-label={place.path}>
          {file.diagnostics.slice(0, SHOWN).map((problem, index) => (
            <li key={index}>
              <button type="button" onClick={() => open(place.root, place.path, problem.line + 1)}>
                {place.path}:{problem.line + 1} {problem.severity}: {problem.message}
                {file.stale ? " (stale)" : ""}
              </button>
            </li>
          ))}
        </ul>
      ))}
    </details>
  );
}
