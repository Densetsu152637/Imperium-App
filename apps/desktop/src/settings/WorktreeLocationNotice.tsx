// Settings → Worktrees: where worktrees go now, and the deprecated `sessions.worktree_dir` with a
// "Move to Worktrees settings" action (`worktrees.location`, the user's own call, which rewrites
// only the user's config.toml).

import { useCallback, useEffect, useState } from "react";
import type { WorktreesLocationResult } from "@imperium/protocol";
import { Notice } from "@imperium/ui";
import { Row } from "../components/SettingsRow";
import type { DaemonClient } from "@imperium/client";
import { callAsUser } from "../daemon/userCall";
import { ServerUnavailable } from "../shared/ServerUnavailable";
import { legacyNotice } from "./worktreeLocation";

export function WorktreeLocationNotice(props: { client: DaemonClient; onMoved: () => void }) {
  if (props.client.daemon?.server === true) {
    return <ServerUnavailable>A server does not tell a connection where its worktrees go. The settings below still apply there.</ServerUnavailable>;
  }
  return <WorktreeLocation {...props} />;
}

function WorktreeLocation({ client, onMoved }: { client: DaemonClient; onMoved: () => void }) {
  const [result, setResult] = useState<WorktreesLocationResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [moving, setMoving] = useState(false);

  const load = useCallback((move: boolean) => {
    setError(null);
    return callAsUser<WorktreesLocationResult>(client, "worktrees.location", { move_legacy: move })
      .then(setResult)
      .catch((reason: unknown) => setError(String(reason instanceof Error ? reason.message : reason)));
  }, [client]);
  useEffect(() => void load(false), [load]);

  const notice = legacyNotice(result);
  const move = async () => {
    setMoving(true);
    await load(true);
    setMoving(false);
    onMoved();
  };
  return (
    <>
      {result && (
        <Row
          label="New worktrees go to"
          description="For every environment without a worktree folder override of its own. Auto-fix worktrees for pull requests always go in the data folder."
        >
          <code>{result.path}</code>
        </Row>
      )}
      {notice && (
        <Notice
          tone="warn"
          title="Older worktree folder setting"
          action={
            <button className="primary" disabled={!notice.canMove || moving} title={notice.reason ?? undefined} onClick={() => void move()}>
              Move to Worktrees settings
            </button>
          }
        >
          {notice.text}
          {notice.reason && <> {notice.reason}</>}
        </Notice>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </>
  );
}
