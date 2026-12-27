// What the share dialog lists. Names, paths and replaced text come from the session, so they are
// only ever drawn as plain text.

import type { RedactionArtefact, RedactionSpan } from "@imperium/protocol";

import { BINARY_WARNING, canKeep } from "./sharing";

export function SpanList({ spans, keep, busy, onKeep }: { spans: RedactionSpan[]; keep: string[]; busy: boolean; onKeep: (id: string) => void }) {
  return (
    <ul>
      {spans.map((span) => (
        <li key={span.id}>
          {span.what} in {span.place}: <code>{span.before}</code>
          <mark>{keep.includes(span.id) ? "kept" : "replaced"}</mark>
          <code>{span.after}</code>
          {canKeep(span) && (
            <label>
              <input type="checkbox" disabled={busy} checked={keep.includes(span.id)} onChange={() => onKeep(span.id)} /> Keep
            </label>
          )}
        </li>
      ))}
      {spans.length === 0 && <li>Nothing was found to replace.</li>}
    </ul>
  );
}

/** Files that are not text: each is left out until the user ticks it. */
export function BinaryList({ artefacts, chosen, busy, onChoose }: { artefacts: RedactionArtefact[]; chosen: string[]; busy: boolean; onChoose: (name: string) => void }) {
  const binary = artefacts.filter((artefact) => artefact.binary);
  if (!binary.length) return null;
  return (
    <ul aria-label="Files that are not text">
      {binary.map((artefact) => (
        <li key={artefact.name}>
          <label>
            <input type="checkbox" disabled={busy} checked={chosen.includes(artefact.name)} onChange={() => onChoose(artefact.name)} />{" "}
            Include <code>{artefact.name}</code>
          </label>
          {chosen.includes(artefact.name) && <p role="alert">{BINARY_WARNING}</p>}
        </li>
      ))}
    </ul>
  );
}
