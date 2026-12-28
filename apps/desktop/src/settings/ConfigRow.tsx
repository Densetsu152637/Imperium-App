// One daemon setting from `config.describe`, with the control for its kind.

import { useEffect, useState, type ReactNode } from "react";
import type { ConfigEntry } from "@imperium/protocol";
import { Badge } from "@imperium/ui";
import { Select } from "../components/Select";
import { Row } from "../components/SettingsRow";
import { Switch as Toggle } from "../components/Switch";
import { enumOptions, optionLabel } from "./configOptions";

const SOURCE_LABEL: Record<ConfigEntry["source"], string> = {
  default: "",
  user: "",
  app: "set in the model configuration",
  project: "set by the project",
  env: "set by an environment variable",
};

/** One daemon setting; text fields save when they lose focus, on Enter, or when Esc closes Settings. */
export function ConfigRow({ entry, disabled, onSet, server = false, readOnly = false }: { entry: ConfigEntry; disabled: boolean; server?: boolean; /** The value is shown and cannot be changed or reset. */ readOnly?: boolean; onSet: (key: string, value: unknown) => void }) {
  const text = (value: unknown) =>
    Array.isArray(value) ? value.join("\n") : value === null || value === undefined ? "" : String(value);
  const [draft, setDraft] = useState(text(entry.value));
  useEffect(() => setDraft(text(entry.value)), [entry.value]);

  const commit = () => {
    if (draft === text(entry.value)) return;
    const trimmed = draft.trim();
    switch (entry.kind) {
      case "integer":
      case "number": {
        if (trimmed === "") return onSet(entry.key, null);
        const number = Number(trimmed);
        if (Number.isNaN(number)) return setDraft(text(entry.value));
        return onSet(entry.key, entry.kind === "integer" ? Math.round(number) : number);
      }
      case "path_list":
      case "string_list":
        return onSet(
          entry.key,
          draft
            .split("\n")
            .map((line) => line.trim())
            .filter(Boolean),
        );
      default:
        return onSet(entry.key, trimmed === "" ? null : trimmed);
    }
  };

  const overridden = SOURCE_LABEL[entry.source];
  const fallback = Array.isArray(entry.default) ? entry.default.join(", ") : text(entry.default);
  const shown = entry.kind === "bool" ? (entry.default === true ? "On" : "Off") : entry.kind === "enum" && fallback ? optionLabel(entry.key, fallback) : fallback || "not set";
  const badge = (
    <>
      {entry.source === "user" && <span className="settings-default">Default: {shown}</span>}
      {entry.restart && <Badge>Needs restart</Badge>}
      {overridden && <Badge>{overridden}</Badge>}
      {entry.source === "user" && !readOnly && (
        <button className="ghost reset-link" onClick={() => onSet(entry.key, null)} aria-label={`Reset ${entry.label} to its default`}>
          Reset
        </button>
      )}
    </>
  );
  // A draft typed and left with Esc (which closes Settings) is saved, as leaving the field would.
  const commitOnEscape = (event: { key: string }) => {
    if (event.key === "Escape") commit();
  };

  let control: ReactNode;
  if (entry.kind === "bool") {
    control = <Toggle checked={entry.value === true} onChange={(next) => onSet(entry.key, next)} label={entry.label} disabled={disabled || readOnly} />;
  } else if (entry.kind === "enum") {
    control = (
      <Select
        value={text(entry.value)}
        options={enumOptions(entry).filter((option) => !server || entry.key !== "isolation.tier" || option.value !== "container")}
        onChange={(next) => onSet(entry.key, next)}
        disabled={disabled || readOnly}
        placeholder={entry.default === null || entry.default === undefined ? "Not set" : `Default: ${optionLabel(entry.key, text(entry.default))}`}
        aria-label={entry.label}
      />
    );
  } else if (entry.kind === "path_list" || entry.kind === "string_list") {
    control = (
      <textarea
        className="field"
        value={draft}
        rows={Math.min(Math.max(draft.split("\n").length, 2), 6)}
        placeholder="One per line"
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={commitOnEscape}
        disabled={disabled || readOnly}
        aria-label={entry.label}
      />
    );
  } else {
    control = (
      <input
        className={`field${entry.kind === "integer" || entry.kind === "number" ? " numeric" : ""}`}
        type={entry.kind === "integer" || entry.kind === "number" ? "number" : "text"}
        spellCheck={false}
        value={draft}
        placeholder={text(entry.default) ? `Default: ${text(entry.default)}` : entry.kind === "secret_ref" ? "Secret name" : "Not set"}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") (event.target as HTMLInputElement).blur();
          commitOnEscape(event);
        }}
        disabled={disabled || readOnly}
        aria-label={entry.label}
      />
    );
  }
  return (
    <Row label={entry.label} description={entry.description} badge={badge} tooltip={entry.source === "default" ? `Default: ${shown}` : undefined} controlPlacement={entry.kind === "path_list" || entry.kind === "string_list" ? "below" : "inline"}>
      {control}
    </Row>
  );
}
