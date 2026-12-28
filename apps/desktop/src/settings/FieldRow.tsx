// One settings field: its label, description and control.

import type { CSSProperties } from "react";

import { Notice } from "@imperium/ui";

import { Select } from "../components/Select";
import { Row } from "../components/SettingsRow";
import { Switch as Toggle } from "../components/Switch";
import { DEFAULT_SETTINGS, type AppSettings } from "./settings";
import type { Field } from "./fields";
import { GlassPreview } from "./GlassPreview";

/** A field's default, as its control words it. */
export function defaultText(field: Field): string {
  const value = DEFAULT_SETTINGS[field.key];
  const { control } = field;
  if (control.type === "toggle") return value ? "On" : "Off";
  if (control.type === "slider") return control.format(Number(value));
  if (control.type === "select" || control.type === "swatches") {
    return control.options.find((option) => option.value === value)?.label ?? String(value);
  }
  return String(value);
}

export function FieldRow({
  field,
  value,
  onChange,
}: {
  field: Field;
  value: AppSettings[keyof AppSettings];
  onChange: <K extends keyof AppSettings>(key: K, value: AppSettings[K]) => void;
}) {
  const { control } = field;
  const changed = value !== DEFAULT_SETTINGS[field.key];
  // An unchanged row says its default in the control's tooltip only.
  const fallback = `Default: ${defaultText(field)}`;
  const badge = changed ? (
    <>
      <span className="settings-default">{fallback}</span>
      <button className="ghost reset-link" onClick={() => onChange(field.key, DEFAULT_SETTINGS[field.key])} aria-label={`Reset ${field.label} to its default`}>
        Reset
      </button>
    </>
  ) : undefined;
  return (
    <Row label={field.label} description={field.description} badge={badge} tooltip={changed ? undefined : fallback} controlPlacement={control.type === "slider" || control.type === "swatches" ? "below" : "inline"}>
      {control.type === "toggle" && (
        <Toggle checked={Boolean(value)} onChange={(next) => onChange(field.key, next as never)} label={field.label} />
      )}
      {control.type === "select" && (
        <Select
          value={String(value)}
          options={control.options}
          onChange={(next) => onChange(field.key, next as never)}
          aria-label={field.label}
        />
      )}
      {control.type === "swatches" && (
        <div className="swatches" role="radiogroup" aria-label={field.label}>
          {control.options.map((option) => (
            <button
              key={option.value}
              type="button"
              role="radio"
              aria-checked={value === option.value}
              aria-label={option.label}
              className={`swatch${value === option.value ? " selected" : ""}`}
              style={{ "--swatch": option.color, ...(option.fill ? { "--swatch-fill": option.fill } : {}) } as CSSProperties}
              onClick={() => onChange(field.key, option.value as never)}
            />
          ))}
        </div>
      )}
      {control.type === "slider" && (
        <label className="slider" style={control.safeMax === undefined ? undefined : ({ "--slider-safe": (control.safeMax - control.min) / (control.max - control.min) } as CSSProperties)}>
          {/* The mark at the readable limit: the track goes on past it. */}
          {control.safeMax !== undefined && <span className="slider-safe-mark" aria-hidden="true" />}
          <input
            type="range"
            min={control.min}
            max={control.max}
            step={control.step}
            value={Number(value)}
            onChange={(event) => onChange(field.key, Number(event.target.value) as never)}
            aria-label={field.label}
          />
          <output>{control.format(Number(value))}</output>
        </label>
      )}
      {control.type === "slider" && control.warning && control.safeMax !== undefined && Number(value) > control.safeMax + 1e-9 && (
        <Notice tone="warn" className="slider-warning">
          {control.warning}
        </Notice>
      )}
      {control.type === "slider" && control.preview && <GlassPreview />}
    </Row>
  );
}
