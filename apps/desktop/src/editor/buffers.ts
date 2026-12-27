// The unsaved text of the files open in this window, by session, root and path. It lives in memory
// only: buffer text is never written to any store. A buffer keeps the text and the hash it was
// loaded with, so a save always names what the user actually edited.

import type { FileNeeds, FilesWriteBase } from "@imperium/protocol";
import type { EditorState } from "@codemirror/state";

import { normalise, type Disk } from "./save.ts";

export type Buffer = {
  /** The text on screen and the text last read or saved, both with `\n` breaks. */
  text: string;
  saved: string;
  disk: Disk;
  base: FilesWriteBase | null;
  encoding: string;
  /** The `disk` of the last read taken in, so a re-render never puts an older read back over a save. */
  seen: Disk;
  /** The confirmations given in this tab. */
  confirmed: Set<FileNeeds>;
  /** The editor's state (with its undo history) while the file is not on screen. */
  state?: EditorState;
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
export function syncBuffer(key: string, read: { text: string; disk: Disk; encoding: string }): Buffer {
  const text = normalise(read.text);
  let buffer = buffers.get(key);
  if (!buffer) {
    buffer = { text, saved: text, disk: read.disk, base: baseOf(read.disk), encoding: read.encoding, confirmed: new Set(), seen: read.disk };
    buffers.set(key, buffer);
  } else if (!isDirty(buffer) && buffer.seen !== read.disk) {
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
