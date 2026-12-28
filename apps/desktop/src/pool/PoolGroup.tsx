// The Resources panel's Pool group: the computers this one sends work to. Absent without one.

import type { ComponentType, ReactNode } from "react";
import { Network } from "lucide-react";
import { escapeHidden } from "@imperium/client";

import type { Caller } from "../daemon/userCall";
import { usePoolWorkers } from "./usePool";
import { workerLine } from "./view";

type SectionType = ComponentType<{ icon: ComponentType<{ "aria-hidden"?: boolean }>; title: string; children: ReactNode }>;

export function PoolGroup({ client, Section }: { client: Caller | null; Section: SectionType }) {
  const workers = usePoolWorkers(client);
  if (workers.length === 0) return null;
  return (
    <Section icon={Network} title="Pool">
      <ul className="list" aria-label="Pool workers">
        {workers.map((worker) => (
          <li key={worker.id} className="row">
            <div style={{ minWidth: 0, overflowWrap: "anywhere" }}>
              <strong>{escapeHidden(worker.name)}</strong>
              <div className="muted">{escapeHidden(workerLine(worker))}</div>
            </div>
          </li>
        ))}
      </ul>
    </Section>
  );
}
