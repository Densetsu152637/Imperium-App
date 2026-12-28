// The environment window's Sessions part (under General): how a session the user starts here begins. Each of
// the three follows Settings until changed; a pick in the new-session panel wins over them.

import { useEffect, useId, useState } from "react";

import type { ConfigDescribeResult, ConfigEntry, EnvironmentCodeMode, SessionMode } from "@imperium/protocol";

import { Field } from "../../components/Field";
import { Select } from "../../components/Select";
import { useProfileChoices } from "../../panels/ProfileSelect";
import { NATIVE, profileLabel } from "../../sessions/profiles";
import {
  builtInMode,
  CODE_MODE_LABELS,
  followLabel,
  MODE_LABELS,
  workerMissing,
} from "../environmentSections";
import type { WindowState } from "./windowState";

/** `harness.code_mode` as the daemon describes it; null until read, or when it cannot say. */
function useCodeModeSetting({ client }: WindowState): ConfigEntry | null {
  const [entry, setEntry] = useState<ConfigEntry | null>(null);
  useEffect(() => {
    let live = true;
    client?.call<ConfigDescribeResult>("config.describe", {}).then(
      (result) => live && setEntry(result.entries.find((row) => row.key === "harness.code_mode") ?? null),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [client]);
  return entry;
}

export function SessionsSection({ w, onOpenSettings }: { w: WindowState; onOpenSettings?: () => void }) {
  const { client, builtin, sessions, setSessions, disabled } = w;
  const offNote = useId();
  const workerNote = useId();
  const profiles = useProfileChoices(client);
  const codeSetting = useCodeModeSetting(w);
  const ratioOff = profiles.kind === "off";
  const builtIn = builtInMode(builtin, !ratioOff);
  const mode = sessions.mode || builtIn;
  const select = profiles.kind === "ready" ? profiles.select.trim() : "";
  const profileNow =
    select && select !== NATIVE ? profileLabel(select) : mode === "code" && !ratioOff ? "Default" : "Native";
  const offered = profiles.kind === "ready" ? profiles.options : [];
  const codeNow = CODE_MODE_LABELS[codeSetting?.value as EnvironmentCodeMode] ?? "unknown";
  const missing = workerMissing(codeSetting?.description);
  const wantsScripts = sessions.codeMode === "on" || sessions.codeMode === "auto";

  return (
    <div className="environment-section">
      <h3 className="field-label">Sessions</h3>
      <Field label="New sessions start in" hint="Chat is Imperium's own agent loop; Code runs a Ratio profile.">
        <Select
          value={sessions.mode}
          disabled={disabled}
          options={[
            { value: "", label: followLabel(MODE_LABELS[builtIn]) },
            { value: "chat", label: MODE_LABELS.chat },
            { value: "code", label: MODE_LABELS.code },
          ]}
          onChange={(value) => setSessions((draft) => ({ ...draft, mode: value as SessionMode | "" }))}
        />
      </Field>
      <Field label="Ratio profile" hint="The profile a session started here runs. A pick in the new-session panel wins.">
        <Select
          value={sessions.profile}
          disabled={disabled || ratioOff}
          aria-describedby={ratioOff ? offNote : undefined}
          options={[
            { value: "", label: followLabel(profileNow) },
            // A saved profile that is not offered stays selectable until changed.
            ...(sessions.profile && !offered.some((option) => option.value === sessions.profile)
              ? [{ value: sessions.profile, label: profileLabel(sessions.profile) }]
              : []),
            ...offered.map((option) => ({ value: option.value, label: option.label, description: option.description })),
          ]}
          onChange={(profile) => setSessions((draft) => ({ ...draft, profile }))}
        />
      </Field>
      {ratioOff && (
        <p className="field-hint" id={offNote} role="note">
          Ratio profiles are off in your settings: Settings → Agents → Ratio profiles.
          {onOpenSettings && (
            <>
              {" "}
              <button type="button" className="ghost small" onClick={onOpenSettings}>
                Open Settings
              </button>
            </>
          )}
        </p>
      )}
      <Field label="Code mode (agents may run small scripts)" hint="On offers it to every agent; Auto only to a model that runs on this machine.">
        <Select
          value={sessions.codeMode}
          disabled={disabled}
          aria-describedby={missing && wantsScripts ? workerNote : undefined}
          options={[
            { value: "", label: followLabel(codeNow) },
            { value: "on", label: CODE_MODE_LABELS.on },
            { value: "auto", label: CODE_MODE_LABELS.auto },
            { value: "off", label: CODE_MODE_LABELS.off },
          ]}
          onChange={(value) => setSessions((draft) => ({ ...draft, codeMode: value as EnvironmentCodeMode | "" }))}
        />
      </Field>
      {missing && (
        <p className="field-hint" id={workerNote} role="note">
          Code mode needs Imperium's script worker (imperium-script) installed beside Imperium Core. {missing}
        </p>
      )}
    </div>
  );
}
