// The middle panel while no session is open (and after New session): a composer for the first
// message with the new session's options under it — its environment (the selected one), its
// model (the configured default, or none), its Ratio profile (`harness.select`, or native; for
// this session only), whether it is narrowed to one subfolder or mounted
// read-only, and, for an environment with a git folder, whether it starts on worktrees. Sending
// creates the session with those options and sends the message.

import { ArrowUp } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import type { ConfigDescribeResult, EnvironmentInfo, LocalModelRow, ModelRow } from "@imperium/protocol";

import { IconButton } from "../components/IconButton";
import { Notice } from "@imperium/ui";
import { Select } from "../components/Select";
import { Switch } from "../components/Switch";
import type { DaemonClient } from "@imperium/client";
import { environmentById } from "../environments/byId";
import { foundBesides, houseModelSuggestion } from "../models/houseModels";
import { PrincepsCard, useHouse } from "../models/local/PrincepsCard";
import { useChangeSettings, useSettings } from "../settings/settings";
import { modelIsOff } from "../models/modelAvailability";
import { asSpec, modelOptions } from "./ModelSelect";
import { ModelSetup } from "./ModelSetup";
import { WORKTREE_LABELS } from "../environments/environmentSections";
import { harnessToSend, shownProfile } from "../sessions/profiles";
import { ProfileSelect, useProfileChoices } from "./ProfileSelect";
import { useKept } from "../sessions/useKept";

export type NewSessionOptions = {
  environmentId: string;
  /** A model spec, or null for none (the session waits for one). */
  model: string | null;
  worktree: boolean;
  /** A folder inside the environment's folders to narrow the session to; empty for none. */
  subfolder: string;
  /** Mount the session's folders read-only. */
  readOnly: boolean;
  /** The Ratio profile to create it with (`session.create` `harness`); null sends none (untouched picker, Ratio off, or a daemon without profiles). */
  profile: string | null;
  text: string;
};

type Props = {
  /** Which daemon the message is written for (`daemonKey`): each keeps its own unsent one. */
  daemon: string;
  environments: EnvironmentInfo[];
  /** Ids of environments with a folder in a git repository (they can start on worktrees). */
  gitEnvironments: string[];
  /** The selected environment, offered first. */
  environmentId: string | null;
  onSelectEnvironment: (id: string) => void;
  models: ModelRow[];
  localModels: LocalModelRow[];
  /** `models.local.enabled`: local models are on. While off, first run skips them. */
  localOn?: boolean;
  /** `models.default` as the daemon applies it (from `models.local`); undefined until known. */
  defaultModel?: string | null;
  /** Whether the daemon has reported the model table and the local models; false hides the house-model card. */
  modelsLoaded: boolean;
  client: DaemonClient | null;
  /** Creates the session and sends the message; rejects with the daemon's reason. */
  onCreate: (options: NewSessionOptions) => Promise<void>;
  /** Refreshes the model lists after the setup added a folder or an endpoint. */
  onModelsChanged: () => void;
  /** Opens the model dialog's Local models page (for its Hugging Face download form). */
  onOpenLocalModels: () => void;
  /** Opens Settings on the Agents pane (where Ratio profiles are turned on). */
  onOpenAgentSettings?: () => void;
};

/** `models.default` from the daemon's configuration, or null when unset. */
function useDefaultModel(client: DaemonClient | null): { model: string | null; loaded: boolean } {
  const [state, setState] = useState<{ model: string | null; loaded: boolean }>({ model: null, loaded: false });
  useEffect(() => {
    if (!client) return;
    let live = true;
    client
      .call<ConfigDescribeResult>("config.describe", {})
      .then((config) => {
        const value = config.entries.find((entry) => entry.key === "models.default")?.value;
        if (live) setState({ model: typeof value === "string" && value ? value : null, loaded: true });
      })
      .catch(() => live && setState({ model: null, loaded: true }));
    return () => {
      live = false;
    };
  }, [client]);
  return state;
}

export function NewSessionPanel({
  daemon,
  environments,
  gitEnvironments,
  environmentId,
  onSelectEnvironment,
  models,
  localModels,
  localOn = true,
  defaultModel,
  modelsLoaded,
  client,
  onCreate,
  onModelsChanged,
  onOpenLocalModels,
  onOpenAgentSettings,
}: Props) {
  const settings = useSettings();
  const changeSettings = useChangeSettings();
  const [draft, setDraft] = useKept(`new-session:${daemon}`, "");
  // Undefined until the user picks: then the configured default applies.
  const [chosenModel, setChosenModel] = useState<string | undefined>(undefined);
  const [worktree, setWorktree] = useState(false);
  const [subfolder, setSubfolder] = useState("");
  const [readOnly, setReadOnly] = useState(false);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const defaults = useDefaultModel(client);
  const profiles = useProfileChoices(client);
  const house = useHouse(client);
  // Null until the user picks: then the environment's default applies. Never written back to
  // the setting.
  const [pickedProfile, setPickedProfile] = useState<string | null>(null);

  useEffect(() => field.current?.focus(), []);

  // The selected environment, else Home (built in, so there is always a choice made), else a
  // pinned one, else the first.
  const environment =
    environmentById(environments, environmentId) ??
    environments.find((env) => env.builtin) ??
    environments.find((env) => env.pinned) ??
    environments[0] ??
    null;
  // Home is the built-in environment: its sessions default to chat, a custom one's to code.
  const home = environment?.builtin ?? true;
  // The environment's own mode and profile, which an untouched picker starts on.
  const own = environment?.sessions;
  const profile = shownProfile(profiles, pickedProfile, home, own);
  const hasGit = environment !== null && gitEnvironments.includes(environment.id);
  // Narrowing needs project folders to narrow: Home has none until the user adds some.
  const narrowable = environment !== null && environment.folders.length > 0;
  const narrowed = narrowable && (subfolder.trim() !== "" || readOnly);
  // The daemon's live default wins: it changes at once when a model is made the default.
  const configuredDefault = asSpec(models, defaultModel !== undefined ? defaultModel : defaults.model);
  // A default that is switched off ("Use this model") counts as none: a session cannot start on it.
  const defaultIsOff = configuredDefault !== null && modelIsOff(configuredDefault, models, localModels);
  const defaultSpec = defaultIsOff ? null : configuredDefault;
  const usable = models.some((row) => row.endpoint_configured) || localModels.some((row) => !row.problem && row.enabled);
  const needsSetup = client !== null && !defaultSpec && !usable;
  const suggestion =
    client !== null && !defaultSpec
      ? houseModelSuggestion(
          {
            hostedConfigured: models.filter((row) => row.endpoint_configured).length,
            localFound: foundBesides(localModels),
            defaultModel: defaultSpec,
            loaded: modelsLoaded,
            localEnabled: localOn,
          },
          settings.houseModelsDismissed,
          house.status,
        )
      : null;
  // A choice made before its model was switched off no longer stands.
  const chosen = chosenModel !== undefined && modelIsOff(chosenModel, models, localModels) ? undefined : chosenModel;
  const model = chosen ?? defaultSpec ?? "";
  const options = [
    // Without a configured default a session may start with no model; its messages wait.
    ...(defaultSpec ? [] : [{ value: "", label: "No model", description: "Pick one later; messages wait until then" }]),
    ...modelOptions(models, localModels, model || null, settings.modelMarks),
  ];
  const blocker = !client
    ? "Imperium Core is not connected. Reconnect from the bar at the top of the window."
    : !environment
      ? environments.length === 0
        ? "Create an environment first (Projects → New environment)"
        : "Choose an environment"
      : environment.folders.length === 0 && !environment.builtin
        ? `Add a folder to ${environment.name} first`
        : null;

  const create = () => {
    const text = draft.trim();
    if (!environment || blocker || creating) return;
    setCreating(true);
    setError(null);
    onCreate({
      environmentId: environment.id,
      model: model || null,
      worktree: hasGit && worktree && !narrowed,
      subfolder: narrowable ? subfolder.trim() : "",
      readOnly: narrowable && readOnly,
      profile: harnessToSend(profiles, pickedProfile, home, own),
      text,
    }).then(() => setDraft(""), (reason: unknown) => {
      setError(reason instanceof Error ? reason.message : String(reason));
      setCreating(false);
    });
  };
  const enterSends = settings.sendKey === "enter";

  return (
    <div className="session new-session-view">
      <div className="new-session-intro">
        <h3>New session</h3>
        <p className="muted">
          {environment ? (
            <>
              In <strong>{environment.name}</strong>
              {environment.folders[0] ? <span title={environment.folders[0]}> · {environment.folders[0]}</span> : null}
            </>
          ) : (
            "Choose an environment to work in."
          )}
        </p>
      </div>

      {error && (
        <Notice tone="danger" className="new-session-error">
          {error}
        </Notice>
      )}

      {suggestion && (
        <PrincepsCard
          house={house}
          client={client}
          rows={localModels}
          defaultModel={defaultSpec}
          onChanged={onModelsChanged}
          onDismiss={() => changeSettings((current) => ({ ...current, houseModelsDismissed: true }))}
        />
      )}
      {needsSetup && <ModelSetup client={client} onChanged={onModelsChanged} onDownload={onOpenLocalModels} localOff={!localOn} />}

      <form
        className="composer"
        onSubmit={(event) => {
          event.preventDefault();
          create();
        }}
      >
        <textarea
          ref={field}
          value={draft}
          aria-label="First message"
          placeholder={`What should the agent do? (${enterSends ? "Enter" : "Ctrl+Enter"} starts the session)`}
          onChange={(event) => setDraft(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter") return;
            const modified = event.ctrlKey || event.metaKey;
            if (enterSends ? !event.shiftKey && !modified : modified) {
              event.preventDefault();
              create();
            }
          }}
          rows={1}
        />
        <IconButton
          type="submit"
          icon={ArrowUp}
          label="Start session"
          tooltip={blocker ?? (draft.trim() ? "Start the session and send this message" : "Start the session")}
          variant="primary"
          className="send"
          disabled={blocker !== null || creating}
        />
      </form>

      <div className="session-footer new-session-options" role="group" aria-label="New session options">
        <Select
          aria-label="Environment"
          className="footer-select"
          value={environment?.id ?? ""}
          placeholder="Environment"
          onChange={onSelectEnvironment}
          options={environments.map((env) => ({
            value: env.id,
            label: env.name,
            description: env.folders.length === 0 ? (env.builtin ? "Built in: web files and connectors" : "No folders yet") : env.folders[0],
          }))}
        />
        <span className="model-select">
          <Select
            aria-label="Model"
            className="model-select-button"
            value={model}
            placeholder="No model"
            onChange={setChosenModel}
            options={options}
          />
          {defaultIsOff && (
            <small className="muted" role="note">
              Your default model is off; pick one.
            </small>
          )}
        </span>
        <ProfileSelect choices={profiles} value={profile} home={home} own={own} onChange={setPickedProfile} onOpenSettings={onOpenAgentSettings} />
        {narrowable && (
          <>
            <input
              type="text"
              className="field new-session-subfolder"
              aria-label="Only this subfolder"
              placeholder="Whole environment"
              title="Narrow the session to one folder inside the environment: an absolute path, or relative to its first folder"
              value={subfolder}
              onChange={(event) => setSubfolder(event.target.value)}
            />
            <label
              className="option-row new-session-worktree"
              title="The agent can read the folders but never change them; commands need isolation.tier os or container"
            >
              <Switch checked={readOnly} onChange={setReadOnly} label="Read-only" />
              Read-only
            </label>
          </>
        )}
        {hasGit && (
          <label className="option-row new-session-worktree" title={WORKTREE_LABELS.newSessionHint}>
            <Switch checked={worktree && !narrowed} onChange={setWorktree} label={WORKTREE_LABELS.newSession} disabled={narrowed} />
            {WORKTREE_LABELS.newSession}
          </label>
        )}
        <span className="session-footer-spacer" />
        {blocker && <span className="muted new-session-blocker">{blocker}</span>}
      </div>
    </div>
  );
}
