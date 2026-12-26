// The Permissions section: the rules and the permission mode.

import { useEffect, useState } from "react";
import type { PermissionSet, PermissionsResult } from "@imperium/protocol";
import { PermissionsEditor, samePermissions } from "../components/PermissionsEditor";
import { LoadingState } from "../components/LoadingState";
import { Notice } from "@imperium/ui";
import { Row } from "../components/SettingsRow";
import type { DaemonClient } from "@imperium/client";
import { userCaller } from "../daemon/userCall";
import { ServerReadOnly } from "./ServerReadOnly";
import { useUnsavedEdit } from "./unsavedEdits";

/** Global path grants and permission rules (`permissions.get` / `permissions.set`), saved to the config file. */
export function PermissionsSection({ client }: { client: DaemonClient }) {
  const [saved, setSaved] = useState<PermissionsResult | null>(null);
  const [draft, setDraft] = useState<PermissionSet>({ grants: [], rules: [] });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    client
      .call<PermissionsResult>("permissions.get", {})
      .then((result) => {
        if (!live) return;
        setSaved(result);
        setDraft(result.global);
      })
      .catch((failure: unknown) => live && setError(String(failure instanceof Error ? failure.message : failure)));
    return () => {
      live = false;
    };
  }, [client]);

  const readOnly = client.daemon?.server === true;
  const changed = saved !== null && !samePermissions(draft, saved.global);

  const save = async (): Promise<boolean> => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const result = await userCaller.call<PermissionsResult>("permissions.set", {
        grants: draft.grants,
        rules: draft.rules.filter((rule) => rule.tool.trim()),
      });
      setSaved(result);
      setDraft(result.global);
      setNotice("Saved. Rules apply to running sessions from their next tool call; paths apply to sessions started from now on.");
      return true;
    } catch (failure) {
      setError(String(failure instanceof Error ? failure.message : failure));
      return false;
    } finally {
      setBusy(false);
    }
  };

  useUnsavedEdit("permissions", "Permissions", changed, save);
  if (!saved) return error ? <Notice tone="danger">{error}</Notice> : <LoadingState />;

  return (
    <>
      {readOnly && <ServerReadOnly />}
      <Row
        label="Every environment"
        description="Paths and rules here apply to every session, beside its environment's own (edit an environment to add those). Environments in a container, WSL, or over SSH get only their own paths, since these are paths on this computer."
      />
      <PermissionsEditor value={draft} onChange={setDraft} presets={saved.presets} disabled={busy || readOnly} />
      {error && (
        <Notice tone="danger">
          {error}
        </Notice>
      )}
      {notice && !changed && <Notice tone="ok">{notice}</Notice>}
      {!readOnly && (
        <div className="permissions-actions">
          <button onClick={() => setDraft(saved.global)} disabled={busy || !changed}>
            Revert
          </button>
          <button className="primary" onClick={() => void save()} disabled={busy || !changed}>
            Save
          </button>
        </div>
      )}
    </>
  );
}
