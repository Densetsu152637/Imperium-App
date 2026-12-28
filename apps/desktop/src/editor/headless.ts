// Writes made without the file being on screen: saving a tab that is being closed, and creating a
// new file. Both go through the same relay as the editor's own save.

import { attachedToken, NOT_CONNECTED } from "../daemon/userCall.ts";
import { writeFile, type FilesWriteRefusal } from "../files/bridge.ts";
import type { Buffer } from "./buffers.ts";
import { mustAsk, readOnlyReason, tooLargeToSave, TOO_LARGE_TO_SAVE, writeParams } from "./save.ts";

type Place = { sessionId: string; root: number; path: string };

/** Saves the buffer. "ask" when only the editor on screen can save it (a confirmation is due); else null or why not. */
export async function saveBuffer(place: Place, buffer: Buffer): Promise<string | null> {
  const token = attachedToken();
  if (token === null) return NOT_CONNECTED;
  if (!buffer.base || readOnlyReason(buffer.disk, { onServer: false, cut: false }) !== null || mustAsk(buffer.disk.needs, buffer.confirmed)) return "ask";
  const sent = buffer.text;
  const params = writeParams(place, sent, buffer.disk, buffer.base, buffer.encoding, buffer.disk.needs);
  if (tooLargeToSave(params.text)) return TOO_LARGE_TO_SAVE;
  try {
    const result = await writeFile(params, token);
    // The buffer is the editor's long-lived state for this file: a save is recorded in it.
    Object.assign(buffer, {
      saved: sent,
      base: { hash: result.hash, file_id: result.file_id },
      disk: { ...buffer.disk, hash: result.hash, fileId: result.file_id },
    });
    return null;
  } catch (failure) {
    return (failure as FilesWriteRefusal).message;
  }
}

/** Creates an empty file; an existing name is refused by the daemon. Null when created. */
export async function createFile(place: Place): Promise<string | null> {
  const token = attachedToken();
  if (token === null) return NOT_CONNECTED;
  try {
    await writeFile({ session_id: place.sessionId, root: place.root, path: place.path, base: null, create: true, text: "", encoding: "utf8", bom: false }, token);
    return null;
  } catch (failure) {
    const refusal = failure as FilesWriteRefusal;
    return refusal.code === -32011 ? "A file with that name already exists." : refusal.message;
  }
}
