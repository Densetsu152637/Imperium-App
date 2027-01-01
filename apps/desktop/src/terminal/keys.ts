// The one input sender (terminal panes, D10): no other file names the command that types into a
// shell (test/terminalSender.test.ts scans the sources). Bytes come only from xterm.js' `onData`
// and `onBinary`: the user's keys and pastes, and the emulator's own answers to the shell's queries.
// It also says which keys do not go to the shell: copy and paste.

import { invoke } from "@tauri-apps/api/core";

import type { KeyLike } from "../settings/shortcuts.ts";
import { ask, type Invoke, type Result } from "./attach.ts";

/** The most bytes one call carries (the relay takes 64 KiB). */
export const INPUT_BYTES = 32 * 1024;

const base64 = (bytes: Uint8Array): string => btoa(Array.from(bytes, (byte) => String.fromCharCode(byte)).join(""));

const pieces = (bytes: Uint8Array): Uint8Array[] =>
  Array.from({ length: Math.ceil(bytes.length / INPUT_BYTES) }, (_, at) => bytes.subarray(at * INPUT_BYTES, (at + 1) * INPUT_BYTES));

export type Sender = {
  /** Text typed or pasted (`onData`). */
  text: (data: string) => Promise<Result<null>>;
  /** Raw bytes, one per character (`onBinary`, mouse reports). */
  binary: (data: string) => Promise<Result<null>>;
};

/** A sender for one terminal; what it sends arrives in the order it was given. */
export function createSender(url: string, terminalId: string, call: Invoke = invoke): Sender {
  let tail: Promise<Result<null>> = Promise.resolve({ ok: true, value: null });
  const send = (bytes: Uint8Array): Promise<Result<null>> => {
    tail = pieces(bytes).reduce(
      (before, piece) => before.then(() => ask<null>("terminal_input", { url, terminalId, data: base64(piece) }, call)),
      tail,
    );
    return tail;
  };
  return {
    text: (data) => send(new TextEncoder().encode(data)),
    binary: (data) => send(Uint8Array.from(data, (char) => char.charCodeAt(0) & 0xff)),
  };
}

export type KeyAction = "copy" | "paste" | "shell";

/** What a key pressed in the terminal does: everything goes to the shell but copy and paste. */
export function keyAction(event: KeyLike, mac: boolean): KeyAction {
  const chord = mac ? event.metaKey && !event.ctrlKey && !event.shiftKey : event.ctrlKey && event.shiftKey && !event.metaKey;
  if (!chord || event.altKey) return "shell";
  const key = event.key.toLowerCase();
  return key === "c" ? "copy" : key === "v" ? "paste" : "shell";
}
