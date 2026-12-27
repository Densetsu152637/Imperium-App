// The one way an agent's status is shown: its state, and the daemon's reason and warning.

import type { PersistentAgentStatus } from "@imperium/protocol";
import { Badge } from "@imperium/ui";

import { AGENT_STATE_LABELS } from "../../sessions/agentPage.ts";

export function AgentStatusDisplay({ status }: { status: PersistentAgentStatus | undefined }) {
  if (!status) return <span className="muted">Status unknown</span>;
  const { label, tone } = AGENT_STATE_LABELS[status.state] ?? { label: status.state, tone: "neutral" as const };
  return (
    <span className="agent-status">
      <Badge tone={tone}>{label}</Badge>
      {status.reason && <span className="muted">{status.reason}</span>}
      {status.warning && <span className="muted">Warning: {status.warning}</span>}
    </span>
  );
}
