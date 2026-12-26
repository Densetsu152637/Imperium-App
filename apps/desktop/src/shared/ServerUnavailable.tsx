// Says why an action is not offered in a window connected to a server.

import type { ReactNode } from "react";

import { Notice } from "@imperium/ui";

/** The reason an action that a server refuses to every connection is left out, and what to do instead. */
export const ServerUnavailable = ({ children }: { children: ReactNode }) => (
  <Notice tone="info" title="Not available on a server">
    {children}
  </Notice>
);
