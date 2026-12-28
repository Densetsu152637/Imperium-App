// What the daemon refuses of a `files.write` (crates/imperium-core/src/files/write.rs, rpc/files.rs),
// for the stand-in of the browser checks (fake-files.ts). Types only are imported, so node's test
// runner covers it without the workspace's packages (fake-write.test.ts).

import type { FileEncoding, FileNeeds, FilesWriteParams } from "@imperium/protocol";

export type WriteRefusal = { code: number; message: string; data?: unknown };
/** The file on disk, as a save compares it. */
export type Held = { hash: string; fileId: string; size: number };
/** How a save treats a file; an existing file without rules is not writable. */
export type WriteRules = { needs?: "secret" | "harness"; refusal?: string };

const INVALID_PARAMS = -32602;
const FORBIDDEN = -32005;
const CONFLICT = -32011;
const MAX_EDITABLE = 4 * 1_048_576;

/** How `files.read` reports each encoding `files.write` takes. */
export const READ_ENCODINGS = { utf8: "utf-8", utf16le: "utf-16le", utf16be: "utf-16be" } as const satisfies Record<FileEncoding, string>;

const NEEDS = { secret: true, harness: true } as const satisfies Record<FileNeeds, true>;

const string = (value: unknown) => typeof value === "string";
const boolean = (value: unknown) => typeof value === "boolean";
const object = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null;

/** Every field of the protocol's type: a new or renamed one does not compile until it is here. */
const SHAPE = {
  session_id: string,
  root: (value) => Number.isInteger(value) && (value as number) >= 0,
  path: string,
  base: (value) => value === null || (object(value) && string(value.hash) && string(value.file_id)),
  create: (value) => value === undefined || boolean(value),
  text: string,
  encoding: (value) => typeof value === "string" && Object.hasOwn(READ_ENCODINGS, value),
  bom: boolean,
  confirmed: (value) => value === undefined || (Array.isArray(value) && value.every((one) => typeof one === "string" && Object.hasOwn(NEEDS, one))),
} satisfies Record<keyof FilesWriteParams, (value: unknown) => boolean>;

const invalid = (message: string): WriteRefusal => ({ code: INVALID_PARAMS, message });
const forbidden = (message: string, data?: unknown): WriteRefusal => ({ code: FORBIDDEN, message, ...(data === undefined ? {} : { data }) });
const conflict = (held: Held | undefined): WriteRefusal =>
  held
    ? { code: CONFLICT, message: "the file changed since it was opened; nothing was saved", data: { hash: held.hash, file_id: held.fileId, size: held.size } }
    : { code: CONFLICT, message: "the file is not there any more; nothing was saved", data: { deleted: true } };

/** The daemon's refusal of `sent`, in the daemon's order, or null when it would save. */
export function refusedWrite(sent: unknown, held: (path: string) => Held | undefined, rules: (path: string) => WriteRules | undefined): WriteRefusal | null {
  if (!object(sent)) return invalid("the parameters are not an object");
  for (const [field, fits] of Object.entries(SHAPE)) {
    if (!fits(sent[field])) return invalid(`invalid ${field}: ${JSON.stringify(sent[field])?.slice(0, 80)}`);
  }
  const params = sent as FilesWriteParams;
  if (/^[/\\]|[\\:\0]|(^|\/)\.\.(\/|$)/.test(params.path)) return invalid("the path is not one inside the root");
  if (params.base && params.create) return invalid("a new file has no base; send base or create");
  if (!params.base && !params.create) return invalid("a save needs the base it was made from, or create");
  if (params.encoding !== "utf8" && !params.bom) return invalid("UTF-16 is saved only with a byte order mark");
  const utf8 = new TextEncoder().encode(params.text).length;
  const encoded = params.encoding === "utf8" ? utf8 + (params.bom ? 3 : 0) : params.text.length * 2 + 2;
  if (utf8 > MAX_EDITABLE || encoded > MAX_EDITABLE) return invalid("the text is over 4 MiB, the most a save writes");

  const file = held(params.path);
  if (params.base && !file) return conflict(undefined);
  const rule = rules(params.path);
  if (rule?.refusal) return forbidden(rule.refusal);
  if (rule?.needs && !params.confirmed?.includes(rule.needs)) return forbidden("this file needs your confirmation to be saved", { needs: rule.needs });
  if (!file) return null;
  if (!params.base || params.base.hash !== file.hash || params.base.file_id !== file.fileId) return conflict(file);
  if (!rule) return forbidden("this file is not one the editor can save");
  if (file.size > MAX_EDITABLE) return forbidden("the file is over 4 MiB; larger files are shown read-only");
  return null;
}
