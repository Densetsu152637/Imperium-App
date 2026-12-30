// What a Settings row of the app's own settings is made of.

import type { AppSettings } from "../settings";

export type Control =
  | { type: "toggle" }
  | { type: "select"; options: { value: string; label: string }[] }
  // The colours of colours.ts, as the theme in effect draws them: ColourSettingRow, not FieldRow, draws the row.
  | { type: "colours" }
  // `preview`: the row also shows the small picture of the window (GlassPreview). `safeMax`: the
  // slider goes on past this value, which is marked on its track, and `warning` shows while it is past it.
  | { type: "slider"; min: number; max: number; step: number; format: (value: number) => string; preview?: boolean; safeMax?: number; warning?: string };

export type Field = { key: keyof AppSettings; section: string; label: string; description: string; control: Control };

export const percent = (value: number) => `${Math.round(value * 100)}%`;

export const choices = (entries: [string, string][]) => entries.map(([value, label]) => ({ value, label }));
