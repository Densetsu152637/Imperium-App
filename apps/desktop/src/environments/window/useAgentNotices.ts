// The unread notices of an environment's persistent agents: counted on the Agents row, and marked
// read when that section is opened.

import { useEffect, useState } from "react";

import type { DaemonClient } from "@imperium/client";
import type { NoticesListResult } from "@imperium/protocol";

import { wideningCaller, type Caller } from "../../daemon/userCall.ts";

/**
 * Counts an environment's unread notices and, with `open`, marks them read. Listing is an ordinary
 * call; marking read is the user's (the daemon refuses the window's own connection), so it goes on
 * `wideningCaller`. A refused mark still shows the count.
 */
export async function readNotices(client: Pick<DaemonClient, "call" | "daemon">, environmentId: string, open: boolean, show: (unread: number) => void, user: Caller = wideningCaller(client)): Promise<void> {
  const { notices } = await client.call<NoticesListResult>("notices.list", { unread_only: true });
  const ids = notices.filter((notice) => notice.environment_id === environmentId).map((notice) => notice.id);
  const marked = open && ids.length > 0 && (await user.call("notices.mark_read", { ids }).then(() => true, () => false));
  show(marked ? 0 : ids.length);
}

export function useAgentNotices(client: DaemonClient | null, environmentId: string | null, open: boolean): number {
  const [unread, setUnread] = useState(0);
  useEffect(() => {
    if (!client || !environmentId) return;
    let live = true;
    // A daemon from before stored notices refuses the list: there is nothing to count.
    void readNotices(client, environmentId, open, (count) => {
      if (live) setUnread(count);
    }).catch(() => undefined);
    return () => {
      live = false;
    };
  }, [client, environmentId, open]);
  return unread;
}
