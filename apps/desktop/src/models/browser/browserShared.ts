// What the model browser's files share: the error text of an unknown failure and the daemon calls' type.

import type { browserApi } from "./browserModel";

export { errorMessage as message } from "../../shared/errorMessage.ts";

/** The browser's daemon calls (`browserApi` bound to a client). */
export type Api = ReturnType<typeof browserApi>;
