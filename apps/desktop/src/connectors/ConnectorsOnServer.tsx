// Why the Connectors window only shows a server's connectors.

import { ServerUnavailable } from "../shared/ServerUnavailable";

/** A server refuses to add, configure, test, switch, sign in to and remove connectors for every connection (`rpc/connectors.rs`). */
export const ConnectorsOnServer = () => (
  <ServerUnavailable>
    A server adds, changes, tests and removes connectors for no connection. Add them to the server's configuration file, and their keys to
    its Docker secrets.
  </ServerUnavailable>
);
