// The Consul escalation toggle (Settings → Agents): what turning it on writes, and what the
// confirmation says first. Every key is the user's own setting (userOnlySettings.ts).

/** The `config.set` calls of the toggle, in order. On writes the profile last, so a failed write
 * leaves escalation unbound; off unsets the profile only. */
export function escalationWrites(on: boolean): { key: string; value: unknown }[] {
  if (!on) return [{ key: "escalation.profile", value: null }];
  return [
    { key: "escalation.kinds", value: ["approval_declined", "tool_failed", "critic_rejected"] },
    { key: "escalation.threshold", value: 2 },
    { key: "escalation.profile", value: "consul" },
  ];
}

/** Asked before turning it on, whatever the permission mode. */
export const ESCALATION_QUESTION = {
  title: "Let Consul take over tasks that keep failing?",
  body:
    "When a task in a work-mode session is rejected twice (you decline an approval, a tool fails or a critic refuses the result), " +
    "the Consul profile takes it over. A takeover spends more on models, under the usual step, budget and takeover limits, " +
    "and can read, edit and run what the task could, under the same permission rules. It does not retry a call you declined. " +
    "Chat sessions do not escalate.",
  confirmLabel: "Turn on",
};

/** Makes the change; turning on asks first. Resolves to whether anything was written; a failed
 * write rejects and stops the rest. */
export async function setEscalation(
  on: boolean,
  confirm: (question: typeof ESCALATION_QUESTION) => Promise<boolean>,
  write: (key: string, value: unknown) => Promise<unknown>,
): Promise<boolean> {
  if (on && !(await confirm(ESCALATION_QUESTION))) return false;
  for (const { key, value } of escalationWrites(on)) await write(key, value);
  return true;
}
