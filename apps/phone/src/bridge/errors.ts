import { RpcError } from "@imperium/client";
import type { ErrorObject } from "@imperium/protocol";

/** What the native side says went wrong (`ErrorKind` in `src-tauri/src/bridge/error.rs`). */
export type FailureKind =
  | "rpc"
  | "offline"
  | "unpaired"
  | "certificate_changed"
  | "pairing_refused"
  | "invalid"
  | "storage"
  | "locked"
  | "failed";

type Failure = { kind: FailureKind; message: string; rpc?: ErrorObject };

/** A command that failed on this phone, not on the computer. */
export class BridgeFailure extends Error {
  readonly kind: FailureKind;
  constructor({ kind, message }: Failure) {
    super(message);
    this.kind = kind;
  }
}

const isFailure = (reason: unknown): reason is Failure =>
  typeof reason === "object" && reason !== null && "kind" in reason && "message" in reason && typeof reason.message === "string";

/** A command's rejection as an error: the computer's own answer as an `RpcError`. */
export function toError(reason: unknown): Error {
  if (reason instanceof Error) return reason;
  if (!isFailure(reason)) return new Error(String(reason));
  return reason.rpc ? new RpcError(reason.rpc) : new BridgeFailure(reason);
}

/** What to tell the user, as a sentence. */
export function describe(reason: unknown): string {
  const text = toError(reason).message.trim() || "Something went wrong";
  const sentence = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(sentence) ? sentence : `${sentence}.`;
}
