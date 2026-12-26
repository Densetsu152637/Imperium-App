// Settings the desktop app saves only on this computer's daemon, shown while a server is attached.

import { Notice } from "@imperium/ui";

/** Why the settings below cannot be changed here, and where to change them. */
export const ServerReadOnly = () => (
  <Notice tone="info" title="Read-only on a server">
    The desktop app changes these settings only on this computer's daemon. On the server, use <code>imperium config set</code> or
    edit its configuration file.
  </Notice>
);
