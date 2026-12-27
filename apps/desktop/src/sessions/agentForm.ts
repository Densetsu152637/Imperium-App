// The agent form's content and what saving it sends (pure, so the rules are tested without a
// window). Creating and editing use the same form, and only Save sends anything.

import type { EnvironmentAgent, Initiative } from "@imperium/protocol";

import { type PermissionDraft, agentDraftDirty, draftOfPermissions, nameProblem, nameTaken, parseNames, permissionsChanged, permissionsOfDraft } from "./agents.ts";

/** The longest an agent's request may wait, in minutes (a week). */
export const MAX_EXPIRY_MINUTES = 10_080;

/** The agent form's content. */
export type AgentDraft = {
  id: string | null;
  name: string;
  role: string;
  /** The chosen model; "" for the default. */
  model: string;
  access: PermissionDraft;
  /** The permissions the form opened with: they are sent only when the user changed them. */
  initial: PermissionDraft;
  initiative: Initiative;
  /** The permission mode the agent is fixed to; "" follows the global setting. */
  mode: string;
  /** The effort the agent is fixed to; "" follows the global setting. */
  effort: string;
  /** Minutes an unattended request waits, as typed; "" is the global setting. */
  expiry: string;
  /** The first message to a new agent; unused when editing. */
  firstTask: string;
};

/** The form for `agent`, or for a new agent. */
export function agentDraftOf(agent: EnvironmentAgent | null): AgentDraft {
  const access = draftOfPermissions(agent?.permissions);
  return {
    id: agent?.id ?? null,
    name: agent?.name ?? "",
    role: agent?.role ?? "",
    model: agent?.model ?? "",
    access,
    initial: access,
    initiative: agent?.initiative ?? "off",
    mode: agent?.permission_mode ?? "",
    effort: agent?.effort ?? "",
    expiry: agent?.request_expiry_minutes ? String(agent.request_expiry_minutes) : "",
    firstTask: "",
  };
}

/** Why the form cannot be saved, or null. */
export function agentDraftProblem(draft: AgentDraft, agents: EnvironmentAgent[]): string | null {
  // Only spaces at the edges are dropped: a separator or a control there is refused, as the
  // daemon refuses it, not quietly trimmed.
  const name = draft.name.replace(/^ +| +$/g, "");
  const problem = nameProblem(name);
  if (problem) return problem;
  if (nameTaken(agents, name, draft.id ?? undefined)) return `This environment already has an agent named “${name}”.`;
  const expiry = draft.expiry.trim();
  if (expiry !== "" && !(/^\d+$/.test(expiry) && Number(expiry) >= 1 && Number(expiry) <= MAX_EXPIRY_MINUTES)) {
    return `Request expiry is a whole number of minutes from 1 to ${MAX_EXPIRY_MINUTES}, or empty.`;
  }
  return null;
}

/** The call Save makes. An edit sends only what differs from the saved agent. */
export function agentSaveCall(
  draft: AgentDraft,
  saved: EnvironmentAgent | null,
): { method: "environments.agent_create" | "environments.agent_update"; params: Record<string, unknown> } {
  const base = {
    name: draft.name.replace(/^ +| +$/g, ""),
    role: draft.role.trim(),
    permissions: permissionsChanged(draft.initial, draft.access) ? permissionsOfDraft(draft.access) : undefined,
  };
  const expiry = draft.expiry.trim() === "" ? 0 : Number(draft.expiry.trim());
  if (draft.id === null) {
    return {
      method: "environments.agent_create",
      params: {
        ...base,
        model: draft.model || undefined,
        initiative: draft.initiative === "off" ? undefined : draft.initiative,
        permission_mode: draft.mode || undefined,
        effort: draft.effort || undefined,
        request_expiry_minutes: expiry || undefined,
        first_task: draft.firstTask.trim() || undefined,
      },
    };
  }
  const before = agentDraftOf(saved);
  return {
    method: "environments.agent_update",
    params: {
      agent_id: draft.id,
      ...base,
      // "" goes back to the default model.
      model: draft.model === before.model ? undefined : draft.model,
      initiative: draft.initiative === before.initiative ? undefined : draft.initiative,
      permission_mode: draft.mode === before.mode ? undefined : draft.mode || "follow",
      effort: draft.effort === before.effort ? undefined : draft.effort || "follow",
      request_expiry_minutes: draft.expiry.trim() === before.expiry ? undefined : expiry,
    },
  };
}

/** Whether leaving the form would lose something. */
export const agentFormDirty = (draft: AgentDraft, saved: EnvironmentAgent | null): boolean => agentDraftDirty(draft, saved);

/**
 * Saves the form. A problem or a refused call reports the error and leaves the form as it is;
 * only a successful call reaches `onSaved`.
 */
export async function saveAgentDraft<R>(
  draft: AgentDraft,
  agents: EnvironmentAgent[],
  send: (method: "environments.agent_create" | "environments.agent_update", params: Record<string, unknown>) => Promise<R>,
  onSaved: (result: R) => void,
  onError: (message: string) => void,
): Promise<void> {
  const problem = agentDraftProblem(draft, agents);
  if (problem) {
    onError(problem);
    return;
  }
  const call = agentSaveCall(draft, agents.find((agent) => agent.id === draft.id) ?? null);
  let result: R;
  try {
    result = await send(call.method, call.params);
  } catch (failure) {
    onError(failure instanceof Error ? failure.message : String(failure));
    return;
  }
  onSaved(result);
}

/** A starting point for an agent's role; choosing one only fills the field. */
export const ROLE_TEMPLATES: readonly { id: string; label: string; role: string }[] = [
  { id: "planner", label: "Planner", role: "Keep the plan current: break goals into steps, note what blocks each, and say what to do next." },
  { id: "reviewer", label: "Reviewer", role: "Review recent changes and open designs: point out bugs, missing tests and unclear decisions. Do not change files unless asked." },
  { id: "maintainer", label: "Maintainer", role: "Watch for failing checks, outdated dependencies and stale documentation, and propose small fixes." },
  { id: "researcher", label: "Researcher", role: "Find and compare sources on the questions asked, and report what is known, with links, and what is uncertain." },
];

/** One row of a tool picker: an installed name, or a saved one that is no longer installed. */
export type PickerRow = { name: string; checked: boolean; missing: boolean };

/** The installed names, then the saved ones that are missing; saved names are never dropped. */
export function pickerRows(installed: readonly string[], selected: string): PickerRow[] {
  const chosen = parseNames(selected);
  const fold = (name: string) => name.toLowerCase();
  const picked = new Set(chosen.map(fold));
  const known = new Set(installed.map(fold));
  return [
    ...parseNames(installed.join(",")).map((name) => ({ name, checked: picked.has(fold(name)), missing: false })),
    ...chosen.filter((name) => !known.has(fold(name))).map((name) => ({ name, checked: true, missing: true })),
  ];
}

/** `selected` (comma separated) with `name` added or taken out. */
export function togglePicked(selected: string, name: string, checked: boolean): string {
  const others = parseNames(selected).filter((other) => other.toLowerCase() !== name.toLowerCase());
  return (checked ? [...others, name] : others).join(", ");
}

/**
 * What to say before an agent is added to an environment whose folders do not exist, or null.
 * `missing` is null when the daemon cannot tell, which warns about nothing but an empty list.
 */
export function folderWarning(folders: readonly string[], missing: readonly string[] | null): string | null {
  if (folders.length === 0) return "This environment has no folder. An agent added to it starts once you add one.";
  const gone = folders.filter((folder) => missing?.includes(folder));
  if (gone.length === 0) return null;
  if (gone.length === folders.length) return `None of this environment's folders exists: ${gone.join(", ")}. The agent has nowhere to work.`;
  return `These folders of this environment do not exist: ${gone.join(", ")}.`;
}
