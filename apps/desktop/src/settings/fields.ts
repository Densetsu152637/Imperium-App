// The settings the window shows as plain fields, by section.

import { windowFrameChoices } from "./appearance.ts";
import { WINDOW_SAFE_LIMIT } from "./glass";
import { DARK_PALETTES, LIGHT_PALETTES, paletteOptions } from "./palettes";
import { ACCENTS, type AppSettings } from "./settings";

type Control =
  | { type: "toggle" }
  | { type: "select"; options: { value: string; label: string }[] }
  // `color` rings the swatch; `fill`, when given, is the picture painted in it (a palette's glow) in place of the flat colour.
  | { type: "swatches"; options: { value: string; label: string; color: string; fill?: string }[] }
  // `preview`: the row also shows the small picture of the window (GlassPreview). `safeMax`: the
  // slider goes on past this value, which is marked on its track, and `warning` shows while it is past it.
  | { type: "slider"; min: number; max: number; step: number; format: (value: number) => string; preview?: boolean; safeMax?: number; warning?: string };

export type Field = { key: keyof AppSettings; section: string; label: string; description: string; control: Control };

const percent = (value: number) => `${Math.round(value * 100)}%`;

const choices = (entries: [string, string][]) => entries.map(([value, label]) => ({ value, label }));

/** The `Window frame` row for a system, named by its user agent. */
export function windowFrameField(userAgent: string): Field {
  const { description, options } = windowFrameChoices(userAgent);
  return { key: "windowFrame", section: "appearance", label: "Window frame", description, control: { type: "select", options } };
}

export const FIELDS: Field[] = [
  // General
  {
    key: "restoreSession",
    section: "general",
    label: "Reopen where you left off",
    description: "Select the last project and session when Imperium opens.",
    control: { type: "toggle" },
  },
  {
    key: "autoStartDaemon",
    section: "daemon",
    label: "Start imperium-core with Imperium",
    description: "Start the imperium-core that came with the app when the app opens and none is running.",
    control: { type: "toggle" },
  },
  // Appearance
  {
    key: "theme",
    section: "appearance",
    label: "Theme",
    description: "System follows the operating system. Each theme has its own palette, chosen below.",
    control: { type: "select", options: choices([["system", "System"], ["light", "Light"], ["dark", "Dark"]]) },
  },
  {
    key: "darkPalette",
    section: "appearance",
    label: "Dark palette",
    description: "The backdrop's glow and the surfaces of the dark theme. Navy is the default.",
    control: { type: "swatches", options: paletteOptions(DARK_PALETTES) },
  },
  {
    key: "lightPalette",
    section: "appearance",
    label: "Light palette",
    description: "The backdrop's glow and the surfaces of the light theme. Lilac is the default.",
    control: { type: "swatches", options: paletteOptions(LIGHT_PALETTES) },
  },
  {
    key: "accent",
    section: "appearance",
    label: "Accent colour",
    description: "Buttons, highlights, and the connection light. White is the default; on the light themes it draws as dark ink.",
    control: { type: "swatches", options: Object.entries(ACCENTS).map(([value, { label, base }]) => ({ value, label, color: base })) },
  },
  {
    key: "transparency",
    section: "appearance",
    label: "Transparency",
    description:
      "Glass draws panes as translucent sheets over the backdrop; Reduced makes every surface opaque, the window solid and turns blur off, whatever the two sliders below say. System follows the operating system's reduced-transparency and contrast settings. High-contrast (forced) colours are always reduced.",
    control: { type: "select", options: choices([["system", "System"], ["glass", "Glass"], ["reduced", "Reduced"]]) },
  },
  {
    key: "windowTransparency",
    section: "appearance",
    label: "Window transparency",
    description: `How much of the desktop shows, blurred, through the window. At 0% the window is solid. Up to the mark at ${percent(WINDOW_SAFE_LIMIT)} every text keeps its contrast over any desktop; past it that is your choice. Needs Windows 11 or macOS; elsewhere the window stays solid.`,
    control: {
      type: "slider",
      min: 0,
      max: 1,
      step: 0.05,
      format: percent,
      safeMax: WINDOW_SAFE_LIMIT,
      warning: `Above ${percent(WINDOW_SAFE_LIMIT)}, some text may be hard to read over bright or busy desktops.`,
    },
  },
  {
    key: "glassTransparency",
    section: "appearance",
    label: "Glass transparency",
    description: "How see-through the panes are over the backdrop. At 0% they are solid; 100% is the most that keeps text readable.",
    control: { type: "slider", min: 0, max: 1, step: 0.05, format: percent, preview: true },
  },
  windowFrameField(typeof navigator === "undefined" ? "" : navigator.userAgent),
  {
    key: "uiScale",
    section: "appearance",
    label: "Interface scale",
    description: "The size of everything outside messages and code.",
    control: { type: "slider", min: 0.5, max: 3, step: 0.05, format: percent },
  },
  {
    key: "proseScale",
    section: "appearance",
    label: "Message text",
    description: "The size of conversation text.",
    control: { type: "slider", min: 0.5, max: 3, step: 0.05, format: percent },
  },
  {
    key: "codeScale",
    section: "appearance",
    label: "Code text",
    description: "The size of code blocks and tool output.",
    control: { type: "slider", min: 0.5, max: 3, step: 0.05, format: percent },
  },
  {
    key: "maxProseCh",
    section: "appearance",
    label: "Line length",
    description: "The widest a line of message text gets, in characters.",
    control: { type: "slider", min: 50, max: 200, step: 5, format: (value) => `${value} ch` },
  },
  {
    key: "density",
    section: "appearance",
    label: "Density",
    description: "Spacing between and inside panels.",
    control: { type: "select", options: choices([["compact", "Compact"], ["comfortable", "Comfortable"], ["spacious", "Spacious"]]) },
  },
  {
    key: "proseFont",
    section: "appearance",
    label: "Message font",
    description: "The typeface for conversation text.",
    control: { type: "select", options: choices([["sans", "Sans-serif"], ["serif", "Serif"], ["mono", "Monospace"]]) },
  },
  {
    key: "reduceMotion",
    section: "appearance",
    label: "Reduce motion",
    description: "Turn off animations and transitions.",
    control: { type: "toggle" },
  },
  // Chat
  {
    key: "sendKey",
    section: "chat",
    label: "Send with",
    description: "Which key sends a message; the other inserts a new line.",
    control: { type: "select", options: choices([["enter", "Enter"], ["mod-enter", "Ctrl+Enter"]]) },
  },
  {
    key: "renderMarkdown",
    section: "chat",
    label: "Render Markdown",
    description: "Show agent replies formatted; off shows the raw text. Each session can still switch.",
    control: { type: "toggle" },
  },
  {
    key: "wrapCode",
    section: "chat",
    label: "Wrap long code lines",
    description: "Wrap code and tool output instead of scrolling sideways.",
    control: { type: "toggle" },
  },
  {
    key: "autoScroll",
    section: "chat",
    label: "Follow new output",
    description: "Scroll to the newest message as the agent writes, until you scroll up.",
    control: { type: "toggle" },
  },
  {
    key: "pushToTalkKey",
    section: "chat",
    label: "Push-to-talk key",
    description:
      "Hold it in a session to record, release to put the words in the message box (not sent); Esc cancels. The mic button does the same. Needs speech-to-text: Settings → Media and voice → Push-to-talk transcription.",
    control: {
      type: "select",
      options: choices([
        ["Ctrl+Space", "Ctrl+Space"],
        ["Alt+Space", "Alt+Space"],
        ["Ctrl+Shift+Space", "Ctrl+Shift+Space"],
        ["F8", "F8"],
        ["off", "Off (mic button only)"],
      ]),
    },
  },
  // Notifications
  {
    key: "soundOnApproval",
    section: "notifications",
    label: "Sound when an agent needs approval",
    description: "A short two-note chime.",
    control: { type: "toggle" },
  },
  {
    key: "soundOnFinish",
    section: "notifications",
    label: "Sound when a session finishes",
    description: "A short falling chime when an agent stops working.",
    control: { type: "toggle" },
  },
  {
    key: "titleBadge",
    section: "notifications",
    label: "Mark the window title",
    description: "Put a dot before the title while something needs you and Imperium is in the background.",
    control: { type: "toggle" },
  },
  {
    key: "notifyOnlyInBackground",
    section: "notifications",
    label: "Only when Imperium is in the background",
    description: "Show system notifications only while no Imperium window has focus. Your system's do-not-disturb still applies.",
    control: { type: "toggle" },
  },
  {
    key: "notifyApproval",
    section: "notifications",
    label: "Notify when an agent needs approval",
    description: "A system notification when an agent asks to run a tool, asks you a question, or an action waits for approval.",
    control: { type: "toggle" },
  },
  {
    key: "notifyFinished",
    section: "notifications",
    label: "Notify when a session finishes",
    description: "A system notification when an agent finishes its turn and waits for you.",
    control: { type: "toggle" },
  },
  {
    key: "notifyFailed",
    section: "notifications",
    label: "Notify when a turn fails",
    description: "A system notification when an agent's turn stops on an error.",
    control: { type: "toggle" },
  },
  {
    key: "notifyBudget",
    section: "notifications",
    label: "Notify about budgets and usage",
    description: "A system notification when a budget reaches one of its alert thresholds (Settings → Budgets).",
    control: { type: "toggle" },
  },
  {
    key: "notifyDownload",
    section: "notifications",
    label: "Notify when a model download finishes",
    description: "A system notification when a downloaded model is ready to use.",
    control: { type: "toggle" },
  },
  {
    key: "notifyUpdate",
    section: "notifications",
    label: "Notify when an update is ready",
    description: "A system notification when a new version has downloaded and installs on restart.",
    control: { type: "toggle" },
  },
  {
    key: "notifyInitiative",
    section: "notifications",
    label: "Notify about agents' suggestions and sessions",
    description:
      "A system notification when a persistent agent with initiative suggests work, reminds you what is left, or starts a session.",
    control: { type: "toggle" },
  },
];

// ---- Daemon settings sections (config.describe groups by top-level table) ----
