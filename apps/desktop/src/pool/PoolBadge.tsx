import { useEffect, useState } from "react";
import { Badge } from "@imperium/ui";
import type { Caller } from "../daemon/userCall";
import { indicatorText } from "./model";
import { onWorkerMode, readWorkerMode, type Shown } from "./workerMode";

/** The header's mark that this computer answers others: shown while worker mode is on. */
export function PoolBadge({ client }: { client: Caller | null }) {
  const [mode, setMode] = useState<Shown | null>(null);
  useEffect(() => {
    let live = true;
    const read = () => void readWorkerMode(client).then((value) => { if (live) setMode(value); });
    read();
    const timer = window.setInterval(read, 5000);
    const stop = onWorkerMode(setMode);
    return () => { live = false; window.clearInterval(timer); stop(); };
  }, [client]);
  const text = indicatorText(mode);
  return text === null ? null : (
    <Badge tone="accent" title="Paired computers may send work to this one. Settings → Machine pool turns it off.">
      {text}
    </Badge>
  );
}
