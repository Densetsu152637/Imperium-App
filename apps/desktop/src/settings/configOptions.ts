// The options of an enum setting in the user's words: humanised values, names kept as their
// owners write them, and the permission modes' own names and descriptions (S-18).

import type { ConfigEntry } from "@imperium/protocol";

import { PERMISSION_MODES } from "./permissionModes.ts";

/** Option labels a key's values have in the user's words, where humanising the value is not enough. */
const OPTION_LABELS: Record<string, readonly { value: string; label: string; description: string }[]> = {
  "permissions.mode": PERMISSION_MODES,
  "harness.commit_coauthors": [
    { value: "models", label: "Models used", description: "Credit each identified model that edited the committed files" },
    { value: "imperium", label: "Imperium", description: "Credit Imperium once without naming models" },
    { value: "off", label: "Off", description: "Keep the original commit message" },
  ],
};

/** What an option of `key` is called. */
export function optionLabel(key: string, option: string): string {
  return OPTION_LABELS[key]?.find((entry) => entry.value === option)?.label ?? humanize(option);
}

/** An enum setting's options: their names, what each does where known, and which is the default. */
export function enumOptions(entry: ConfigEntry): { value: string; label: string; description?: string }[] {
  const fallback = entry.default === null || entry.default === undefined ? "" : String(entry.default);
  const known = OPTION_LABELS[entry.key];
  // Where the options have names of their own, they are listed in that order (the footer's too).
  const rank = (option: string) => known?.findIndex((candidate) => candidate.value === option) ?? -1;
  const ordered = known ? [...entry.options].sort((a, b) => (rank(a) < 0 ? 99 : rank(a)) - (rank(b) < 0 ? 99 : rank(b))) : entry.options;
  return ordered.map((option) => {
    const named = known?.find((candidate) => candidate.value === option);
    const parts = [option === fallback ? "Default" : null, named?.description ?? null].filter(Boolean);
    return { value: option, label: optionLabel(entry.key, option), description: parts.length ? parts.join(". ") : undefined };
  });
}

/** Values that are names, written as their owners write them. */
const PROPER: Record<string, string> = {
  cpu: "CPU",
  os: "OS",
  cuda: "CUDA",
  cuda12: "CUDA 12",
  cuda13: "CUDA 13",
  rocm: "ROCm",
  openai: "OpenAI",
  comfyui: "ComfyUI",
  searxng: "SearXNG",
  bwrap: "Bubblewrap",
};

/**
 * `wait_for_reset` → "Wait for reset", `ask` → "Ask"; names keep their spelling (CPU, ROCm), and
 * other values with dots or digits (q8_0, f16) stay as they are.
 */
export function humanize(option: string): string {
  if (PROPER[option]) return PROPER[option];
  if (/[0-9.]/.test(option)) return option;
  const words = option.replace(/[_-]+/g, " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}
