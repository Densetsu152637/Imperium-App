// The edge between the interface and the shell's native window glass (src-tauri/src/window_glass.rs).

import { invoke } from "@tauri-apps/api/core";

import { insideTauri } from "../daemon/connection.ts";

/**
 * Asks the shell to draw this window as native glass (`true`) or solid; resolves to whether the
 * effect is on afterwards. A browser, a detached panel's window and a platform without the effect
 * answer `false`, as does any failure: the window is then solid, and the interface paints its
 * own opaque ground.
 */
export const requestWindowGlass = (enabled: boolean): Promise<boolean> =>
  insideTauri() ? invoke<boolean>("window_glass", { enabled }).then(Boolean, () => false) : Promise.resolve(false);
