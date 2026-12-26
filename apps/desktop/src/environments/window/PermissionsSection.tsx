// The environment window's Permissions section.

import { PermissionsEditor } from "../../components/PermissionsEditor";
import { Row } from "../../components/SettingsRow";
import { isRemote } from "../../panels/EnvironmentRuntimeFields";
import type { WindowState } from "./windowState";

/** The Permissions section. */
export function PermissionsSection({ w }: { w: WindowState }) {
  const { runtime, permissions, setPermissions, presets, disabled } = w;
  return (
    <div className="environment-section">
      <Row
        label="Permissions"
        description="Added to the global permissions in Settings → Permissions; applied with Save. Rules reach running sessions at their next tool call, paths reach sessions started afterwards."
      />
      <PermissionsEditor
        value={permissions}
        onChange={setPermissions}
        presets={presets}
        remote={isRemote(runtime)}
        onServer={w.client?.daemon?.server === true}
        disabled={disabled}
      />
    </div>
  );
}
