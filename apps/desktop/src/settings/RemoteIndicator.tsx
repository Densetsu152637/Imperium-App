// The title-bar notice that this computer is reachable through the relay. No setting hides it.

import { useEffect, useState } from "react";
import type { RemoteStatusResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Badge } from "@imperium/ui";
import { wideningCaller } from "../daemon/userCall";
import { remoteIndicator } from "./remote";
import { wideningCaller } from "../daemon/userCall";

const EVERY_MS = 10_000;

export function RemoteIndicator({ client }: { client: DaemonClient }) {
  const [status, setStatus] = useState<RemoteStatusResult | null>(null);
  useEffect(() => {
    let live = true;
    // A failed read keeps the last answer: the notice never disappears on an error.
    const read = () =>
      void wideningCaller(client).call<RemoteStatusResult>("remote.status", {}).then(
        (next) => live && setStatus(next),
        () => undefined,
      );
    read();
    const timer = setInterval(read, EVERY_MS);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [client]);
  const text = remoteIndicator(status);
  return text === null ? null : <Badge tone="accent">{text}</Badge>;
}
