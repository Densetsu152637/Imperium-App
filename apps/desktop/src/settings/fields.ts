// The settings the window shows as plain fields, by section. Each group of rows is in its own
// file under fields/.

import { APPEARANCE_FIELDS } from "./fields/appearance.ts";
import { CHAT_FIELDS } from "./fields/chat.ts";
import { GENERAL_FIELDS } from "./fields/general.ts";
import { NOTIFICATION_FIELDS } from "./fields/notifications.ts";
import type { Field } from "./fields/types.ts";

export type { Field } from "./fields/types.ts";
export { windowFrameField } from "./fields/appearance.ts";

export const FIELDS: Field[] = [...GENERAL_FIELDS, ...APPEARANCE_FIELDS, ...CHAT_FIELDS, ...NOTIFICATION_FIELDS];

// ---- Daemon settings sections (config.describe groups by top-level table) ----
