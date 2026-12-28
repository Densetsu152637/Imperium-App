// Settings → Notifications.

import type { Field } from "./types.ts";

export const NOTIFICATION_FIELDS: Field[] = [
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
