// The unsaved text of the files open in this window, by session, root and path. It lives in memory
// only: buffer text is never written to any store. A buffer keeps the text and the hash it was
// loaded with, so a save always names what the user actually edited.

import type { FileEncoding, FileNeeds, FilesWriteBase } from "@imperium/protocol";
import type { EditorState } from "@codemirror/state";

import { normalise, type Disk } from "./save.ts";

export type Buffer = {
  /** The text on screen and the text last read or saved, both with `\n` breaks. */
  text: string;
  saved: string;
  disk: Disk;
  base: FilesWriteBase | null;
  encoding: FileEncoding;
  /** The `disk` of the last read taken in, so a re-render never puts an older read back over a save. */
  seen: Disk;
  /** The confirmations given in this tab. */
  confirmed: Set<FileNeeds>;
  /** The editor's state (with its undo history) while the file is not on screen. */
  state?: EditorState;
  /** What the file holds now, when it changed under unsaved text. */
  theirs?: { text: string; disk: Disk; encoding: FileEncoding };
  /** The file changed under a saved text and the editor shows the new one; `mine` is the last save. */
  outside?: { mine?: string };
  /** How often the user saved it: what the language server is told of, never a refresh. */
  saves?: number;
  lastSaved?: string;
  /** The file was deleted: a save creates it again. */
  gone?: boolean;
};

const buffers = new Map<string, Buffer>();

export const bufferKey = (sessionId: string, root: number, path: string): string => JSON.stringify([sessionId, root, path]);
export const isDirty = (buffer: Buffer): boolean => buffer.text !== buffer.saved;
export const baseOf = (disk: Disk): FilesWriteBase | null =>
  disk.hash !== undefined && disk.fileId !== undefined ? { hash: disk.hash, file_id: disk.fileId } : null;

/**
 * The buffer of a file, given what was just read of it. A clean buffer takes the new read; a dirty
 * one keeps its text and its base, so the next save is refused if the file changed underneath.
 */
export function syncBuffer(key: string, read: { text: string; disk: Disk; encoding: FileEncoding }): Buffer {
  const text = normalise(read.text);
  let buffer = buffers.get(key);
  if (!buffer) {
    buffer = { text, saved: text, disk: read.disk, base: baseOf(read.disk), encoding: read.encoding, confirmed: new Set(), seen: read.disk };
    buffers.set(key, buffer);
  } else if (buffer.seen !== read.disk && isDirty(buffer)) {
    buffer.seen = read.disk;
    buffer.gone = false;
    if (text === buffer.text) Object.assign(buffer, { saved: text, disk: read.disk, base: baseOf(read.disk), theirs: undefined });
    else if (read.disk.hash !== buffer.disk.hash) buffer.theirs = { text, disk: read.disk, encoding: read.encoding };
  } else if (buffer.seen !== read.disk) {
    buffer.gone = false;
    buffer.theirs = undefined;
    if (text !== buffer.saved) buffer.outside = { mine: buffer.saved === buffer.lastSaved ? buffer.lastSaved : undefined };
    Object.assign(buffer, { seen: read.disk, text, saved: text, disk: read.disk, base: baseOf(read.disk), encoding: read.encoding });
  }
  return buffer;
}

export const getBuffer = (key: string): Buffer | undefined => buffers.get(key);
/** The open buffers with unsaved text, as their session, root and path. */
export const dirtyFiles = (): { sessionId: string; root: number; path: string }[] =>
  [...buffers].filter(([, buffer]) => isDirty(buffer)).map(([key]) => {
    const [sessionId, root, path] = JSON.parse(key) as [string, number, string];
    return { sessionId, root, path };
  });
export const dropBuffer = (key: string): void => void buffers.delete(key);
