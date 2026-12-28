// The new-session composer's Ratio profile picker (PROFILE-PICK): the profiles the daemon's
// `harnesses.list` says can run a session, starting on the user's `harness.select`. Picking one
// is for this session only; the setting is not changed. With `ratio.enabled` off it stays in its
// place, disabled, with the reason beside it; a daemon without profiles shows no picker.

import { useEffect, useId, useState } from "react";

import type { EnvironmentSessionDefaults, HarnessesListResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Select } from "../components/Select";
import { defaultUnavailable, profileChoices, profileLabel, untouchedOption, type ProfileChoices } from "../sessions/profiles";

/** What `harnesses.list` says, asked once per client; `unavailable` when the daemon cannot say. */
export function useProfileChoices(client: DaemonClient | null): ProfileChoices {
  const [choices, setChoices] = useState<ProfileChoices>({ kind: "loading" });
  useEffect(() => {
    // No daemon, no profiles to wait for: the picker steps aside instead of loading for good.
    if (!client) {
      setChoices({ kind: "unavailable" });
      return;
    }
    let live = true;
    setChoices({ kind: "loading" });
    client.call<HarnessesListResult>("harnesses.list", {}).then(
      (list) => live && setChoices(profileChoices(list)),
      () => live && setChoices({ kind: "unavailable" }),
    );
    return () => {
      live = false;
    };
  }, [client]);
  return choices;
}

type Props = {
  choices: ProfileChoices;
  /** The profile shown (`shownProfile`), or null while none can be picked. */
  value: string | null;
  /** Whether the session is created in Home, where the default is the native loop. */
  home: boolean;
  /** The environment's own mode and profile, which win over the settings. */
  own?: EnvironmentSessionDefaults;
  onChange: (value: string) => void;
  /** Opens Settings on the Agents pane, where the Ratio profiles switch is. */
  onOpenSettings?: () => void;
};

/**
 * Why the picker is off, naming the switch. `harnesses.list` reports the user's own
 * `ratio.enabled`, so this is the user's setting (an environment can only turn it off, which the
 * daemon reports at create time).
 */
const OFF_REASON = "Off in your settings: Settings → Agents → Ratio profiles.";

export function ProfileSelect({ choices, value, home, own, onChange, onOpenSettings }: Props) {
  const noteId = useId();
  if (choices.kind === "unavailable") return null;
  if (choices.kind === "off" || choices.kind === "loading") {
    const off = choices.kind === "off";
    return (
      <span className="model-select profile-select">
        <Select
          aria-label="Profile"
          className="profile-select-button"
          value=""
          placeholder={off ? "Native" : "Loading profiles…"}
          options={[]}
          onChange={onChange}
          inert
          aria-describedby={off ? noteId : undefined}
        />
        {off && (
          <small className="muted profile-select-note" id={noteId} role="note">
            {OFF_REASON}
            {onOpenSettings && (
              <>
                {" "}
                <button type="button" className="ghost small" onClick={onOpenSettings}>
                  Open Settings
                </button>
              </>
            )}
          </small>
        )}
      </span>
    );
  }
  const fallback = untouchedOption(choices, home, own);
  const whose = own?.profile || own?.mode ? "This environment's default" : "Your default";
  const options = choices.options.map((option) => ({
    value: option.value,
    label: option.label,
    description: option === fallback ? `${whose} · ${option.description}` : option.description,
  }));
  return (
    <span className="model-select profile-select">
      <Select aria-label="Profile" className="profile-select-button" value={value ?? ""} placeholder="Native" options={options} onChange={onChange} />
      {!own?.profile && defaultUnavailable(choices) && (
        <small className="muted" role="note">
          Your default profile, {profileLabel(choices.select)}, cannot run a session; pick one.
        </small>
      )}
    </span>
  );
}
