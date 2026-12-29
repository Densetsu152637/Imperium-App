// The sub-headings inside a long pane of daemon settings (S-19): Agents and Models each hold
// several registry sections, which read as one flat list of 40 to 50 rows without them.

/** A key prefix and the heading of the rows it starts; the first matching prefix wins. */
const GROUPS: readonly (readonly [prefix: string, heading: string])[] = [
  ["agents.", "Agent loop"],
  ["context.", "Context"],
  ["ratio.", "Ratio profiles"],
  ["harness.select", "Ratio profiles"],
  ["profile.", "Ratio profiles"],
  ["harness.commit_coauthors", "Git commits"],
  ["harness.", "Small-model aids"],
  ["escalation.", "Escalation"],
  ["limits.", "Resource limits"],
  ["models.", "Models"],
  ["routing.", "Routing"],
  ["runtime.llamacpp.", "llama.cpp"],
  ["runtime.vllm.", "vLLM"],
  ["runtime.cursus.", "Princeps runtime"],
  ["hardware.", "Hardware"],
  ["gpu.", "GPU profile"],
  ["media.image.", "Images"],
  ["media.video.", "Video"],
  ["voice.speak.", "Voice"],
  ["voice.input.", "Voice"],
  ["voice.language", "Voice"],
  ["voice.partials", "Voice"],
  ["voice.", "Speech to text"],
  ["permissions.auto.", "Auto mode"],
  ["permissions.", "Permission mode"],
  ["github.autofix.", "Auto-fix"],
  ["github.automerge.", "Auto-merge"],
  ["resume.", "When usage runs out"],
  ["attachments.", "Attachments"],
  ["terminal.", "Terminals"],
];

/** The heading a key's row sits under; undefined for a key no group names. */
export function groupOf(key: string): string | undefined {
  return GROUPS.find(([prefix]) => key === prefix || key.startsWith(prefix))?.[1];
}

/**
 * A pane's entries under their headings: groups in the order they first appear, entries in the
 * daemon's order within each. A pane with fewer than two headings gets one group with no heading.
 * Entries no group names join a group headed `fallback`.
 */
export function groupEntries<E extends { key: string }>(entries: readonly E[], fallback: string): { heading: string | null; entries: E[] }[] {
  const order: string[] = [];
  const byHeading = new Map<string, E[]>();
  entries.forEach((entry) => {
    const heading = groupOf(entry.key) ?? fallback;
    if (!byHeading.has(heading)) {
      order.push(heading);
      byHeading.set(heading, []);
    }
    byHeading.get(heading)?.push(entry);
  });
  if (order.length < 2) return entries.length ? [{ heading: null, entries: [...entries] }] : [];
  return order.map((heading) => ({ heading, entries: byHeading.get(heading) ?? [] }));
}
