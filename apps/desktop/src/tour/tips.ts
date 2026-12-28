// Contextual first-use tips: a small note the first time a feature is on screen, shown once per
// feature and remembered in the app settings (`tipsSeen`). Free of React and the DOM so it can
// be tested (test/tips.test.ts). Tips are declarative: add an entry to FIRST_USE_TIPS and it
// appears the first time its `target` is visible. They never block input and need no network.

import type { AppSettings } from "../settings/settings.ts";

export type Tip = {
  id: string;
  title: string;
  /** What the tip says: one or two plain sentences. */
  body: string;
  /** A CSS selector for the feature's element: the tip is due once it is on screen. */
  target: string;
};

export const FIRST_USE_TIPS: Tip[] = [
  {
    id: "composer",
    title: "Writing to an agent",
    body: "Send with the key chosen in Settings → Chat. Attach files with the paperclip or by dropping them here, and keep typing while the agent works: messages queue.",
    target: "form.composer",
  },
  {
    id: "approvals",
    title: "An agent is asking first",
    body: "Agents ask before they change things. Review what is requested, then allow or refuse it; Settings → Permissions sets what is always allowed.",
    target: '[data-panel="approvals"]',
  },
  {
    id: "review",
    title: "Reviewing changes",
    body: "Changes an agent made are listed here. Open a file to read its diff before you keep it.",
    target: '[data-panel="review"]',
  },
  {
    id: "agents",
    title: "Agents",
    body: "Each agent has its own instructions, model and permissions. Pick one when you start a session, or edit them here.",
    target: '[data-panel="agents"]',
  },
  {
    id: "browser",
    title: "The browser panel",
    body: "Pages the agent opens show here. You can take over to sign in yourself, then hand control back.",
    target: '[data-panel="browser"]',
  },
  {
    id: "preview",
    title: "Preview",
    body: "A running app or a rendered file appears here, so you can check the result without leaving Imperium.",
    target: '[data-panel="preview"]',
  },
];

/** The ids of the tips already shown, from untrusted settings data. */
export function seenTips(settings: Partial<Pick<AppSettings, "tipsSeen">>): string[] {
  const value: unknown = settings.tipsSeen;
  return Array.isArray(value) ? value.filter((id): id is string => typeof id === "string") : [];
}

/**
 * The tip to show now, or null: the first one not yet seen whose feature is on screen. While
 * something else needs the user (`blocked`: a dialog, the tour) nothing is due.
 */
export function dueTip(tips: Tip[], seen: string[], visible: (selector: string) => boolean, blocked: boolean): Tip | null {
  if (blocked) return null;
  return tips.find((tip) => !seen.includes(tip.id) && visible(tip.target)) ?? null;
}

/** The settings after a tip was shown (it never shows again). */
export function recordTip<T extends Pick<AppSettings, "tipsSeen">>(settings: T, id: string): T {
  const seen = seenTips(settings);
  return seen.includes(id) ? settings : { ...settings, tipsSeen: [...seen, id] };
}

/**
 * Whether Esc should dismiss the tip: only when the key was not already used (a menu or field
 * closed by it) and focus is in the tip or on nothing in particular, so Esc in the composer or
 * a panel keeps its own meaning.
 */
export function escDismisses(event: { key: string; defaultPrevented: boolean }, focus: { inTip: boolean; onBody: boolean }): boolean {
  return event.key === "Escape" && !event.defaultPrevented && (focus.inTip || focus.onBody);
}
