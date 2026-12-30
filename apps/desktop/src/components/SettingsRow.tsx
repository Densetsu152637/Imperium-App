// One row of the Settings window: the title and its control on one line, the description under
// them (two lines, with "More" for the rest), all on the dialog's one left edge. A control that
// needs the width (a text area, a slider, swatches) keeps a line of its own, and in a narrow dialog
// every control wraps under its label (styles/settings.css). A sub-setting sits closer to the row
// above it, and a note row spans the width under its setting.

import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import { Tooltip } from "./Tooltip.tsx";

/** `inline`: the control stands on the label's line. `below`: it keeps a line of its own. */
export type ControlPlacement = "inline" | "below";

/** The elements of a control wrapper that the row's description describes. */
const CONTROLS = '[role="switch"], [role="radiogroup"], [role="combobox"], input, select, textarea, button.select';

/** An `aria-describedby` value with `id` in it once. */
export function describedBy(existing: string | null, id: string): string {
  const ids = (existing ?? "").split(/\s+/).filter(Boolean);
  return ids.includes(id) ? ids.join(" ") : [...ids, id].join(" ");
}

export function Row({
  label,
  description,
  children,
  badge,
  sub = false,
  controlPlacement = "inline",
  tooltip,
}: {
  label: ReactNode;
  description?: ReactNode;
  children?: ReactNode;
  badge?: ReactNode;
  /** Sits closer to the setting it depends on, the row above. */
  sub?: boolean;
  controlPlacement?: ControlPlacement;
  /** Shown on hover of the control (a setting's default). */
  tooltip?: string;
}) {
  const id = useId();
  const text = useRef<HTMLSpanElement>(null);
  const control = useRef<HTMLDivElement>(null);
  const [cut, setCut] = useState(false);
  const [expanded, setExpanded] = useState(false);

  // The whole description is in the page for a screen reader; "More" is for the eye.
  useEffect(() => {
    if (!description) return;
    for (const element of control.current?.querySelectorAll(CONTROLS) ?? []) {
      element.setAttribute("aria-describedby", describedBy(element.getAttribute("aria-describedby"), id));
    }
  });
  useEffect(() => {
    const node = text.current;
    if (!node || expanded) return;
    const measure = () => setCut(node.scrollHeight > node.clientHeight + 1);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [description, expanded]);

  return (
    <div className={`settings-row ${controlPlacement}${description ? " described" : ""}${sub ? " sub" : ""}`}>
      <div className="settings-row-text">
        <span className="settings-row-label">
          {/* The name in its own element: a badge beside it is not part of the name. */}
          <span>{label}</span> {badge}
        </span>
        {description && (
          <span ref={text} id={id} className={`settings-row-description${expanded ? " expanded" : ""}`}>
            {description}
          </span>
        )}
        {(cut || expanded) && (
          <button type="button" className="ghost settings-row-more" aria-expanded={expanded} aria-controls={id} onClick={() => setExpanded(!expanded)}>
            {expanded ? "Less" : "More"}
          </button>
        )}
      </div>
      {/* Always wrapped: a wrapper that came and went with the text would remount the control and drop its focus. */}
      {children !== undefined && (
        <Tooltip text={tooltip}>
          <div ref={control} className="settings-row-control">
            {children}
          </div>
        </Tooltip>
      )}
    </div>
  );
}

/** Full-width content under a setting (a status line, a log), indented like a sub-setting. */
export function RowNote({ children, sub = false }: { children: ReactNode; sub?: boolean }) {
  return <div className={`settings-row-note${sub ? " sub" : ""}`}>{children}</div>;
}
