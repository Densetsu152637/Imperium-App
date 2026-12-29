// Saving the model configuration: Save closes; Ctrl+S saves and keeps the dialog open.

import { errorMessage as message } from "../../shared/errorMessage.ts";
import { useEffect } from "react";
import type { DaemonClient } from "@imperium/client";
import type { ModelConfigResult, ModelSetConfigParams } from "@imperium/protocol";

import { wideningCaller } from "../../daemon/userCall";
import { EXTRA_ARGS_ON_SERVER } from "../modelConfigDrafts";
import type { Availability, ConfigState, Edits } from "./configState";

/**
 * Saves the changed models. With `close`, closes the dialog after; without (Ctrl+S), keeps it
 * open, shows what is now in effect (such as a pool cut to fit or the layers on the GPU), and
 * says so briefly. Closing after that keeps what was saved.
 */
export function useSave(
  client: DaemonClient | null,
  s: ConfigState,
  avail: Availability,
  edits: Edits,
  on: { onClose: () => void; onSaved: () => void },
) {
  const { saving, newDefault, applied, setError, setSaving, setConfig, setLocalDrafts, setTableDrafts, setLocalSwitches, setNewDefault, setApplied } = s;
  const { defaultOff } = avail;
  const save = async (close: boolean) => {
    if (!client || saving) return;
    setError(null);
    let params: ModelSetConfigParams;
    try {
      params = edits.collect();
    } catch (e) {
      setError(message(e));
      return;
    }
    // A server refuses the whole save when one model in it carries extra arguments.
    if (client.daemon?.server === true && params.local.some(({ settings }) => settings.extra_args != null)) {
      setError(EXTRA_ARGS_ON_SERVER);
      return;
    }
    if (params.local.length === 0 && params.table.length === 0 && params.disabled === null) {
      if (close) on.onClose();
      return;
    }
    setSaving(true);
    let switchedDefault: string | null = null;
    try {
      // The new default first: the daemon refuses to switch the old one off while it is the default.
      if (defaultOff !== null && newDefault !== "") {
        await wideningCaller(client).call("models.use", { model: newDefault });
        switchedDefault = newDefault;
      }
      const result = await wideningCaller(client).call<ModelConfigResult>("models.set_config", params);
      on.onSaved();
      if (close) {
        on.onClose();
        return;
      }
      setConfig(result);
      setLocalDrafts({});
      setTableDrafts({});
      setLocalSwitches({});
      setNewDefault("");
      setApplied(true);
    } catch (e) {
      // The default was changed by the first call even though the rest failed.
      if (switchedDefault !== null) {
        on.onSaved();
        setError(`${message(e)} (your default model was already changed to ${switchedDefault})`);
      } else {
        setError(message(e));
      }
    } finally {
      setSaving(false);
    }
  };

  // The "Saved" note after an Apply fades after a moment.
  useEffect(() => {
    if (!applied) return;
    const timer = setTimeout(() => setApplied(false), 2500);
    return () => clearTimeout(timer);
  }, [applied]);
  return save;
}
