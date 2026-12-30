// The rows and tables the model configuration forms share.

import { Info } from "lucide-react";
import { Fragment, useEffect, useId, useRef, useState, type ReactNode } from "react";
import { Badge, Notice } from "@imperium/ui";
import { Switch } from "../components/Switch.tsx";
import { Tooltip } from "../components/Tooltip.tsx";
import { estimateValue, kvLabel, type MemoryEstimate } from "./modelMemory.ts";
import { MAX_ALIAS_CHARS, MAX_CARD_CHARS } from "./modelConfigDrafts.ts";
import { affectsText, ASPECT_LABELS, ESTIMATE_ROWS, type SettingGroup, type SettingSpec } from "./modelSettingsTable.ts";

/**
 * The (i) icon beside a setting: a keyboard-focusable button whose tooltip says in plain words what
 * the setting affects. The shared Tooltip shows it on hover and, at once, on keyboard focus, and
 * links it to the button while it shows (`aria-describedby`). Esc closes the tooltip only when the
 * button has focus: this listener runs before the tooltip's own and prevents the key, which the
 * dialog's Esc handler respects, so the dialog stays open. A hover-only tooltip does not take Esc.
 * The Tooltip cannot be opened by touch, so a tap toggles the same help inline under the name
 * (`aria-expanded`), which a second tap closes.
 */
function InfoTip({ label, children }: { label: string; children: ReactNode }) {
  const button = useRef<HTMLButtonElement>(null);
  const touched = useRef(false);
  const [inline, setInline] = useState(false);
  const helpId = useId();
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // `aria-describedby` is on the button only while its tooltip shows.
      if (event.key === "Escape" && document.activeElement === button.current && button.current?.hasAttribute("aria-describedby")) {
        event.preventDefault();
      }
    };
    document.addEventListener("keydown", onKey, true);
    return () => document.removeEventListener("keydown", onKey, true);
  }, []);
  return (
    <>
      <Tooltip text={children}>
        <button
          ref={button}
          type="button"
          className="info-tip-button"
          aria-label={`What ${label} affects`}
          aria-expanded={inline}
          aria-controls={inline ? helpId : undefined}
          onPointerDown={(event) => {
            touched.current = event.pointerType === "touch" || event.pointerType === "pen" || !window.matchMedia("(hover: hover)").matches;
          }}
          onClick={() => {
            if (touched.current) setInline((open) => !open);
            touched.current = false;
          }}
        >
          <Info aria-hidden="true" />
        </button>
      </Tooltip>
      {inline && (
        <span id={helpId} className="info-tip-inline" role="note">
          {children}
        </span>
      )}
    </>
  );
}

/** One group of settings as a table, with its title and note as the caption. */
function GroupTable({ group, children }: { group: SettingGroup; children: ReactNode }) {
  return (
    <table className="table model-table">
      <caption>
        <span className="model-table-title">{group.title}</span>
        {group.note && <small className="muted">{group.note}</small>}
      </caption>
      <thead className="visually-hidden">
        <tr>
          <th scope="col">Setting</th>
          <th scope="col">Value</th>
          <th scope="col">Reset</th>
        </tr>
      </thead>
      <tbody>{children}</tbody>
    </table>
  );
}

/** A table row: the setting's name with its (i), the value control, and a reset when it is set. */
export function SettingRow({
  spec,
  filled,
  onReset,
  hint,
  unavailable,
  children,
}: {
  spec: Pick<SettingSpec<string>, "label" | "help" | "affects">;
  filled: boolean;
  onReset: () => void;
  hint?: ReactNode;
  /** Why the value cannot be changed (shown instead of the hint). */
  unavailable?: string;
  children: ReactNode;
}) {
  return (
    <tr className={`model-setting-row${unavailable ? " unavailable" : ""}`}>
      <th scope="row">
        <span className="model-setting-name">
          {spec.label}
          <InfoTip label={spec.label}>
            <span className="info-tip-help">{spec.help}</span>
            <span className="info-tip-affects">{affectsText(spec.affects)}</span>
          </InfoTip>
        </span>
        <small className="model-setting-aspects muted">{spec.affects.map((aspect) => ASPECT_LABELS[aspect]).join(" · ")}</small>
      </th>
      <td className="model-setting-value">
        {children}
        {(unavailable ?? hint) && <small className="muted">{unavailable ?? hint}</small>}
      </td>
      <td className="model-setting-reset">
        {filled && !unavailable && (
          <button type="button" className="ghost small reset" onClick={onReset} title="Use the default" aria-label={`Reset ${spec.label}`}>
            reset
          </button>
        )}
      </td>
    </tr>
  );
}

/** The estimated memory of a model as a table: "≈ estimate", updating as the settings change. */
export function MemoryTable({
  estimate,
  updating,
  failed = false,
  remoteNote,
}: {
  estimate: MemoryEstimate;
  updating: boolean;
  /** The last dry run failed: the figures are those before the edit. */
  failed?: boolean;
  remoteNote?: string;
}) {
  const caption = (
    <caption>
      <span className="model-table-title">
        Estimated memory <Badge className="estimate">≈ estimate</Badge>
        {failed ? (
          <span className="muted model-estimate-updating"> out of date: fix the settings below</span>
        ) : (
          updating && <span className="muted model-estimate-updating"> updating…</span>
        )}
      </span>
      <small className="muted">
        {estimate.kind === "remote"
          ? "A hosted model runs on the provider's computers."
          : "What this computer would use with the settings below, from the same planner that loads the model; it updates as you change them."}
      </small>
    </caption>
  );
  if (estimate.kind === "remote") {
    return (
      <table className="table model-table model-memory">
        {caption}
        <tbody>
          <tr className="model-setting-row">
            <th scope="row">
              <span className="model-setting-name">
                Memory on this computer
                <InfoTip label="memory on this computer">
                  <span>
                    {remoteNote ??
                      "This model runs on the provider's servers, so it uses no graphics card or system memory here. Only your network and the provider's price and limits matter."}
                  </span>
                </InfoTip>
              </span>
            </th>
            <td className="model-setting-value">runs remotely</td>
            <td className="model-setting-reset" />
          </tr>
        </tbody>
      </table>
    );
  }
  return (
    <table className={`table model-table model-memory${updating || failed ? " updating" : ""}`}>
      {caption}
      <tbody>
        {ESTIMATE_ROWS.filter((row) => row.key !== "experts" || estimate.expertLayers !== null).map((row) => {
          const label = row.key === "kv" ? kvLabel(estimate) : row.label;
          return (
            <tr key={row.key} className={`model-setting-row${estimate.fits ? "" : " warn"}`}>
              <th scope="row">
                <span className="model-setting-name">
                  {label}
                  <InfoTip label={label}>
                    <span>{row.help}</span>
                  </InfoTip>
                </span>
              </th>
              <td className="model-setting-value">
                <output aria-live="off">{estimateValue(estimate, row.key)}</output>
              </td>
              <td className="model-setting-reset" />
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

/** The "Use this model" row: a switch, and what being off means. */
export function UseRow({
  spec,
  on,
  onSwitch,
  locked,
  defaultChoice,
}: {
  spec: Pick<SettingSpec<string>, "label" | "help" | "affects">;
  on: boolean;
  onSwitch: (on: boolean) => void;
  /** Why the switch cannot be changed. */
  locked?: string;
  defaultChoice: ReactNode;
}) {
  return (
    <SettingRow
      spec={spec}
      filled={false}
      onReset={() => {}}
      hint={
        locked ??
        (on ? "On: routing, the pickers and agents may use it." : "Off: greyed out, never routed or offered, and it cannot be the default.")
      }
    >
      <Switch checked={on} onChange={onSwitch} label={`${spec.label}`} disabled={locked !== undefined} />
      {defaultChoice}
    </SettingRow>
  );
}

type Identity = { alias: string; card: string };

/** Shared alias and card controls. The two forms supply their own defaults and metadata. */
export function identityRows({
  draft, onChange, alias, card, hint, aliasPlaceholder, cardPlaceholder, metadata,
}: {
  draft: Identity;
  onChange: (patch: Partial<Identity>) => void;
  alias: SettingSpec<string>;
  card: SettingSpec<string>;
  hint: string;
  aliasPlaceholder: string;
  cardPlaceholder?: string | null;
  metadata?: ReactNode;
}) {
  return {
    alias: (
      <SettingRow
        key="alias"
        spec={alias}
        filled={draft.alias !== ""}
        onReset={() => onChange({ alias: "" })}
        hint={hint}
      >
        <input
          className="field"
          type="text"
          aria-label={alias.label}
          value={draft.alias}
          placeholder={aliasPlaceholder}
          maxLength={MAX_ALIAS_CHARS}
          spellCheck={false}
          onChange={(e) => onChange({ alias: e.target.value })}
        />
      </SettingRow>
    ),
    card: (
      <SettingRow key="card" spec={card} filled={draft.card !== ""} onReset={() => onChange({ card: "" })}>
        <textarea
          className="field"
          rows={4}
          aria-label={card.label}
          value={draft.card}
          maxLength={MAX_CARD_CHARS}
          placeholder={cardPlaceholder ?? "Good at: coding, tool use. Notes: fast; weak at long documents."}
          onChange={(e) => onChange({ card: e.target.value })}
        />
        {metadata}
      </SettingRow>
    ),
  };
}

/** Rows in the declared group order, followed by the model-wide reset and preview feedback. */
export function SettingsTables({
  groups, rows, onResetAll, previewError,
}: {
  groups: readonly { group: SettingGroup; settings: readonly SettingSpec<string>[] }[];
  rows: Record<string, ReactNode>;
  onResetAll: () => void;
  previewError: string | null;
}) {
  return (
    <>
      {groups.map(({ group, settings }) => (
        <GroupTable key={group.id} group={group}>
          {settings.map((setting) => (
            <Fragment key={setting.key}>{rows[setting.key]}</Fragment>
          ))}
        </GroupTable>
      ))}
      <div className="model-form-actions">
        <button type="button" onClick={onResetAll}>
          Reset model
        </button>
        {previewError && <Notice tone="danger">{previewError}</Notice>}
      </div>
    </>
  );
}
