// The unread notices of an environment's persistent agents: counted on the Agents row, and marked
// read when that section is opened.

import { useEffect, useState } from "react";

import type { DaemonClient } from "@imperium/client";
import type { NoticesListResult } from "@imperium/protocol";

import { wideningCaller } from "../../daemon/userCall.js";

export function useAgentNotices(client: DaemonClient | null, environmentId: string | null, open: boolean): number {
  const [unread, setUnread] = useState(0);
  useEffect(() => {
    if (!client || !environmentId) return;
    let live = true;
    void (async () => {
      const { notices } = await client.call<NoticesListResult>("notices.list", { unread_only: true });
      const ids = notices.filter((notice) => notice.environment_id === environmentId).map((notice) => notice.id);
      // Marking read is the user's own call: the window's connection is refused it.
      if (open && ids.length > 0) await wideningCaller(client).call("notices.mark_read", { ids });
      if (live) setUnread(open ? 0 : ids.length);
      // A daemon from before stored notices refuses the call: there is nothing to count.
    })().catch(() => undefined);
    return () => {
      live = false;
    };
  }, [client, environmentId, open]);
  return unread;
}
