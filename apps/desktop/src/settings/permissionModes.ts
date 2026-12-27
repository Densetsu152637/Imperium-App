// The permission modes in the user's words (S-18): one name and one description per mode, used by
// Settings → Permissions (the mode new sessions start in) and the session footer's mode picker.

/** A permission mode, as `permissions.mode` and `session.control` `set_permission_mode` take it. */
export type PermissionMode = "ask" | "default" | "auto" | "accept_edits" | "plan" | "dont_ask" | "full";

/** Each mode's name and what it does, in the order the pickers list them. */
export const PERMISSION_MODES: readonly { value: PermissionMode; label: string; description: string }[] = [
  { value: "plan", label: "Plan only", description: "Agents read and plan; no writes or commands" },
  { value: "ask", label: "Ask every time", description: "Every write, edit, and command asks, whatever the rules allow" },
  { value: "default", label: "Ask by rules", description: "Writes and commands ask unless a rule allows them" },
  { value: "auto", label: "Auto", description: "A classifier lets routine in-scope calls run; anything unsure asks you" },
  { value: "accept_edits", label: "Accept edits", description: "File edits run without asking; commands follow the rules" },
  { value: "full", label: "Full access", description: "Everything runs except what deny rules or the safety floor stop" },
];

/** Not offered by the pickers (the engine holds it as strictly as plan); shown for a session already in it. */
export const DONT_ASK_MODE = { value: "dont_ask", label: "Don't ask", description: "As strict as Plan only: no writes or commands" } as const;

/** A mode's name ("Ask by rules" for `default`); an unknown value is shown as it came. */
export function permissionModeLabel(mode: string): string {
  return [...PERMISSION_MODES, DONT_ASK_MODE].find((entry) => entry.value === mode)?.label ?? mode;
}
