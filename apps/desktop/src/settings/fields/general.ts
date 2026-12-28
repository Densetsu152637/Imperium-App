// Settings → General and Daemon: the app's start-up rows.

import type { Field } from "./types.ts";

export const GENERAL_FIELDS: Field[] = [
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
];
