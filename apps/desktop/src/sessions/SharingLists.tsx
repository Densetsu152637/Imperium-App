// What the share dialog lists. Names, paths and replaced text come from the session, so they are
// only ever drawn as plain text.

import type { RedactionArtefact, RedactionSpan } from "@imperium/protocol";

import { BINARY_WARNING, canKeep, checkpointNumber, isCheckpointLine } from "./sharing.ts";

export function SpanList({ spans, keep, busy, onKeep }: { spans: RedactionSpan[]; keep: string[]; busy: boolean; onKeep: (id: string) => void }) {
  return (
    <ul>
      {spans.map((span, index) => (
        <li key={span.id || index}>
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

/** Text files that go in, redacted, and whatever else is left out: the user sees each by name. */
export function TextList({ artefacts }: { artefacts: RedactionArtefact[] }) {
  const text = artefacts.filter((artefact) => !artefact.binary && !isCheckpointLine(artefact));
  if (!text.length) return null;
  return (
    <ul aria-label="Text files">
      {text.map((artefact) => (
        <li key={artefact.name}>
          <code>{artefact.name}</code>: {artefact.included ? "included, redacted" : `left out: ${artefact.reason ?? ""}`}
        </li>
      ))}
    </ul>
  );
}

/** Files that are not text: each is left out until the user ticks it. */
export function BinaryList({ artefacts, chosen, busy, onChoose }: { artefacts: RedactionArtefact[]; chosen: string[]; busy: boolean; onChoose: (name: string) => void }) {
  const binary = artefacts.filter((artefact) => artefact.binary && !isCheckpointLine(artefact));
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

/** What the checkpoint pack would hold, what is left out and why, and the binary opt-ins. */
export function CheckpointList({ artefacts, chosen, busy, onChoose }: { artefacts: RedactionArtefact[]; chosen: number[]; busy: boolean; onChoose: (number: number) => void }) {
  const lines = artefacts.filter(isCheckpointLine);
  if (!lines.length) return null;
  return (
    <ul aria-label="Checkpoints">
      {lines.map((line) => {
        const number = checkpointNumber(line.name);
        const optIn = number !== null && (line.binary || chosen.includes(number));
        return (
          <li key={line.name}>
            <code>{line.name}</code>
            {line.reason && <>: {line.reason}</>}
            {optIn && (
              <label>
                {" "}
                <input type="checkbox" disabled={busy} checked={chosen.includes(number)} onChange={() => onChoose(number)} /> Include its binary files
              </label>
            )}
            {optIn && chosen.includes(number) && <p role="alert">{BINARY_WARNING}</p>}
          </li>
        );
      })}
    </ul>
  );
}
