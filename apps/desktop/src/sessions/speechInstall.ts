// What dictation needs when the daemon answers VOICE_NEEDS_INSTALL: a server or a model, with the
// source and size the user is shown before anything is fetched.

/** `codes::VOICE_NEEDS_INSTALL` of the daemon. */
export const VOICE_NEEDS_INSTALL = -32017;

export interface NeedsInstall {
  name: string;
  source: string;
  bytes: number | null;
  /** The catalogue model to install; `null` for the server. */
  model: string | null;
}

export function needsInstall(error: unknown): NeedsInstall | null {
  if (typeof error !== "object" || error === null) return null;
  const { code, data } = error as { code?: unknown; data?: Partial<NeedsInstall> };
  if (code !== VOICE_NEEDS_INSTALL || !data?.name || !data.source) return null;
  return { name: data.name, source: data.source, bytes: data.bytes ?? null, model: data.model ?? null };
}

export const installSize = (bytes: number | null | undefined): string =>
  bytes == null ? "unknown size" : `${Math.ceil(bytes / 1_000_000)} MB`;
