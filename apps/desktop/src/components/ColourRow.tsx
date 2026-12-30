// A row of colour swatches, one of them chosen: a radio group with one tab stop, at the chosen
// colour. The arrows move and choose, Home and End go to the ends. The chosen colour's name stands
// beside the row, so colour is not the only sign. Appearance and the environment window share it.

import { useRef, type CSSProperties } from "react";

import { rowKeyTarget } from "../settings/colours.ts";
import "../styles/settings-colours.css";
import { Tooltip } from "./Tooltip.tsx";

/** `color` rings the swatch; `fill`, when given, is the picture painted in it in place of the flat colour. */
export type ColourOption = { value: string; label: string; color: string; fill?: string };

export function ColourRow({ label, options, value, onChange }: { label: string; options: ColourOption[]; value: string; onChange: (value: string) => void }) {
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const chosen = options.findIndex((option) => option.value === value);
  // With nothing chosen, Tab still has to reach the row.
  const stop = Math.max(chosen, 0);
  return (
    <div className="colour-row">
      <div className="swatches" role="radiogroup" aria-label={label}>
        {options.map((option, index) => (
          <Tooltip key={option.value} text={option.label} describe={false}>
            <button
              ref={(button) => {
                buttons.current[index] = button;
              }}
              type="button"
              role="radio"
              aria-checked={index === chosen}
              aria-label={option.label}
              tabIndex={index === stop ? 0 : -1}
              className={`swatch${index === chosen ? " selected" : ""}`}
              style={{ "--swatch": option.color, ...(option.fill ? { "--swatch-fill": option.fill } : {}) } as CSSProperties}
              onClick={() => onChange(option.value)}
              onKeyDown={(event) => {
                const next = rowKeyTarget(event.key, index, options.length);
                if (next === null) return;
                event.preventDefault();
                onChange(options[next].value);
                buttons.current[next]?.focus();
              }}
            />
          </Tooltip>
        ))}
      </div>
      {/* Each swatch is already named to a screen reader; this is for the eye. */}
      <span className="colour-row-name" aria-hidden="true">
        {options[chosen]?.label}
      </span>
    </div>
  );
}
