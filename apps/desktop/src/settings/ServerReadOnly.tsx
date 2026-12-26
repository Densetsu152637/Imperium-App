// Settings a server takes from no connection, shown while one is attached.

import { Notice } from "@imperium/ui";

/** Why some of the settings below cannot be changed here, and where to change them. */
export const ServerReadOnly = () => (
  <Notice tone="info" title="Some settings are read-only on a server">
    A server takes changes to its phone, API, terminal, trusted project and runtime program settings from no connection. Change them in
    the server's configuration file.
  </Notice>
);
