// The calls Auto mode blocked in a session, and approving one to run once.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { BlockedCall, PermissionsApproveBlockResult, PermissionsBlocksResult, SessionListResult, SessionSummary } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { Row } from "../../components/SettingsRow";
import { Select } from "../../components/Select";
import { wideningCaller } from "../../daemon/userCall";
import { approvalLabel, canApprove, type Approval } from "./scopedRules";

const message = (failure: unknown) => String(failure instanceof Error ? failure.message : failure);

export function RecentlyBlocked({ client, saveOn }: { client: DaemonClient; saveOn: DaemonClient | null }) {
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [sessionId, setSessionId] = useState("");
  const [blocks, setBlocks] = useState<BlockedCall[] | null>(null);
  const [approvals, setApprovals] = useState<Record<string, Approval>>({});
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);

  useEffect(() => {
    let live = true;
    client
      .call<SessionListResult>("session.list")
      .then((result) => live && setSessions(result.sessions.filter((session) => !session.archived)))
      .catch((failure: unknown) => live && setError(message(failure)));
    return () => {
      live = false;
    };
  }, [client, reload]);

  useEffect(() => {
    let live = true;
    setBlocks(null);
    setError(null);
    if (!sessionId) return;
    client
      .call<PermissionsBlocksResult>("permissions.blocks", { session_id: sessionId })
      .then((result) => live && setBlocks(result.blocks))
      .catch((failure: unknown) => live && setError(message(failure)));
    return () => {
      live = false;
    };
  }, [client, sessionId, reload]);

  const approve = async (block: BlockedCall) => {
    if (!canApprove(approvals, block)) return;
    setApprovals((all) => ({ ...all, [block.id]: "sending" }));
    setError(null);
    try {
      const result = await wideningCaller(saveOn ?? client).call<PermissionsApproveBlockResult>("permissions.approve_block", {
        session_id: sessionId,
        block_id: block.id,
      });
      setApprovals((all) => ({ ...all, [block.id]: result.approved ? "approved" : "gone" }));
    } catch (failure) {
      setApprovals(({ [block.id]: _, ...rest }) => rest);
      setError(message(failure));
    }
  };

  return (
    <>
      <Row label="Recently blocked" description="Calls Auto mode refused in a session. Approving one lets that call run once." />
      <div className="runtime-row">
        <Select
          aria-label="Session"
          value={sessionId}
          onChange={setSessionId}
          options={[{ value: "", label: "Choose a session" }, ...sessions.map((s) => ({ value: s.session_id, label: s.title || s.session_id }))]}
        />
        <button onClick={() => setReload((n) => n + 1)}>Refresh</button>
      </div>
      {error && <Notice tone="danger">{error}</Notice>}
      {blocks?.length === 0 && <p>Nothing blocked in this session.</p>}
      <ul className="permission-blocked">
        {blocks?.map((block) => (
          <li key={block.id}>
            <code>
              {block.tool} {block.arguments}
            </code>
            <span>{block.reason}</span>
            <button onClick={() => void approve(block)} disabled={!block.complete || !canApprove(approvals, block)}>
              {approvalLabel(approvals[block.id])}
            </button>
            {!block.complete && <span className="muted">Too long or redacted to show whole, so it cannot be approved</span>}
          </li>
        ))}
      </ul>
    </>
  );
}
