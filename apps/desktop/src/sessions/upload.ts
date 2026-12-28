// Chunked uploads (`session.upload_*`): bytes the page already holds (pasted or picked in a
// browser) go from here; this computer's files in a server window go from Rust (`upload_send`),
// which alone knows their paths.
import { Channel, invoke } from "@tauri-apps/api/core";
import type { DaemonClient } from "@imperium/client";
import type { SessionAttachResult } from "@imperium/protocol";

export const CHUNK_BYTES = 512 * 1024;
/** The first protocol minor with chunked uploads (`SERVER_ATTACH_PROTOCOL`). */
const UPLOAD_PROTOCOL_MINOR = 131;

/** The daemon allows 8 open uploads a connection: later files wait for one of these slots. */
const AT_ONCE = 4;
const slots = { sending: 0 };
const waiting: (() => void)[] = [];

async function inSlot<T>(run: () => Promise<T>): Promise<T> {
  // A slot freed while others wait passes straight to the first of them.
  if (slots.sending >= AT_ONCE) await new Promise<void>((free) => waiting.push(free));
  else slots.sending++;
  try {
    return await run();
  } finally {
    const next = waiting.shift();
    if (next) next();
    else slots.sending--;
  }
}

export type Offer = { id: string; name: string; size: number };

export function takesUploads(client: DaemonClient | null): boolean {
  const protocol = client?.daemon?.protocol;
  return !!protocol && (protocol.major > 0 || protocol.minor >= UPLOAD_PROTOCOL_MINOR);
}

async function base64(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let binary = "";
  for (let at = 0; at < bytes.length; at += 0x8000) binary += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  return btoa(binary);
}

/** Uploads bytes the page holds. The limit is checked before anything is read. */
export function uploadBlob(
  client: Pick<DaemonClient, "call">,
  sessionId: string,
  name: string,
  blob: Blob,
  cancelled: () => boolean,
  progress: (percent: number) => void,
): Promise<SessionAttachResult> {
  return inSlot(() => sendBlob(client, sessionId, name, blob, cancelled, progress));
}

async function sendBlob(
  client: Pick<DaemonClient, "call">,
  sessionId: string,
  name: string,
  blob: Blob,
  cancelled: () => boolean,
  progress: (percent: number) => void,
): Promise<SessionAttachResult> {
  const { max_bytes } = await client.call<{ max_bytes: number }>("session.upload_limit", {});
  if (blob.size > max_bytes) {
    throw new Error(`${name} is ${blob.size} bytes; attachments may be at most ${max_bytes} bytes (sessions.attachment_max_mib)`);
  }
  const { upload_id } = await client.call<{ upload_id: string }>("session.upload_start", { session_id: sessionId, name, size: blob.size });
  try {
    for (let offset = 0; offset < blob.size; offset += CHUNK_BYTES) {
      if (cancelled()) throw new Error("The upload was cancelled.");
      const data = await base64(blob.slice(offset, offset + CHUNK_BYTES));
      await client.call("session.upload_chunk", { upload_id, offset, data });
      progress(Math.floor((Math.min(offset + CHUNK_BYTES, blob.size) * 100) / blob.size));
    }
    if (cancelled()) throw new Error("The upload was cancelled.");
    return await client.call<SessionAttachResult>("session.upload_finish", { upload_id });
  } catch (error) {
    await client.call("session.upload_cancel", { upload_id }).catch(() => undefined);
    throw error;
  }
}

export const chooseFiles = () => invoke<Offer[]>("upload_choose");
export const droppedFiles = () => invoke<Offer[]>("upload_dropped");
export const cancelChosen = (id: string) => void invoke("upload_cancel", { id }).catch(() => undefined);

export function sendChosen(sessionId: string, id: string, progress: (percent: number) => void): Promise<SessionAttachResult> {
  const channel = new Channel<number>();
  channel.onmessage = progress;
  return inSlot(() => invoke<SessionAttachResult>("upload_send", { sessionId, id, progress: channel }));
}
