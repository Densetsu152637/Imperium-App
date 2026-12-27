// Sharing sessions between people: a redacted bundle (`session.bundle`), importing one
// (`session.import`) and forking an imported session (`session.branch` with an environment).
// The daemon answers all three only to the user's own calls.

import type {
  BundleFile,
  RedactionSpan,
  SessionBundleParams,
  SessionBundleReadParams,
  SessionBundleReadResult,
  SessionBundleRemoveParams,
} from "@imperium/protocol";

/** Which dialog a session's menu asked for. */
export type SharingKind = "share" | "import" | "fork";

export const NO_GUARANTEE = "No finding does not mean there are no secrets. Read the session before you share it.";

export const BINARY_WARNING = "It is not text, so nothing in it is replaced. Anything private in it goes to whoever gets the bundle.";

/** What the user chose to put in: everything starts left out, and every secret replaced. */
export type BundleChoices = {
  keep: string[];
  binary: string[];
  memory: boolean;
  personal: boolean;
  checkpoints: boolean;
  /** Numbers of checkpoints whose binary files are accepted unread. */
  binaryCheckpoints: number[];
};

export const NO_CHOICES: BundleChoices = { keep: [], binary: [], memory: false, personal: false, checkpoints: false, binaryCheckpoints: [] };

/** The preview lists the checkpoints among the artefacts; no artefact's own name holds a `/`. */
export const isCheckpointLine = ({ name }: { name: string }): boolean => name === "checkpoints" || name.startsWith("checkpoints/");

/** The checkpoint a line `checkpoints/<number>-<repository>` is about; none for a file line. */
export const checkpointNumber = (name: string): number | null => {
  const found = /^checkpoints\/(\d+)-\d+$/.exec(name);
  return found ? Number(found[1]) : null;
};

export const bundleParams = (sessionId: string, choices: BundleChoices, dryRun: boolean, sign = false): SessionBundleParams => ({
  session_id: sessionId,
  dry_run: dryRun,
  include_memory: choices.memory,
  include_personal: choices.personal,
  include_binary: choices.binary,
  keep: choices.keep,
  include_checkpoints: choices.checkpoints,
  checkpoints: choices.checkpoints ? choices.binaryCheckpoints : [],
  ...(sign ? { sign: true } : {}),
});

/** Only a finding that merely looks like a secret can be left in the bundle. */
export const canKeep = (span: Pick<RedactionSpan, "strength"> & { id?: string }): boolean => span.strength === "heuristic" && !!span.id;

/** `list` with `id` added or removed. */
export const toggle = (list: string[], id: string): string[] => (list.includes(id) ? list.filter((other) => other !== id) : [...list, id]);

/** The spans, one per finding: the same text anywhere in the session has the same id. */
export const findings = (spans: RedactionSpan[]): RedactionSpan[] => [...new Map(spans.map((span) => [span.id || span, span])).values()];

/** The largest bundle the app fetches from a server to save it here. */
export const FETCH_MAX_BYTES = 64 * 1024 * 1024;
const CHUNK = 4 * 1024 * 1024;

type Call = <Result>(method: string, params: unknown) => Promise<Result>;

/** Reads a bundle the daemon made, piece by piece (`session.bundle_read`), then removes it there. */
export async function fetchBundle(call: Call, file: BundleFile, save: (bytes: Uint8Array) => Promise<boolean>): Promise<boolean> {
  const tooLarge = () => new Error("The bundle is too large to fetch. Make it on the computer that runs the server.");
  if (file.size > FETCH_MAX_BYTES) throw tooLarge();
  const bytes = new Uint8Array(file.size);
  let offset = 0;
  while (offset < file.size) {
    const params: SessionBundleReadParams = { name: file.name, offset, len: CHUNK };
    const { data } = await call<SessionBundleReadResult>("session.bundle_read", params);
    const chunk = atob(data);
    if (!chunk.length || offset + chunk.length > file.size) throw new Error("The server sent a different file than it made.");
    for (let index = 0; index < chunk.length; index += 1) bytes[offset + index] = chunk.charCodeAt(index);
    offset += chunk.length;
  }
  if (!(await save(bytes))) return false;
  const remove: SessionBundleRemoveParams = { name: file.name };
  await call("session.bundle_remove", remove);
  return true;
}
