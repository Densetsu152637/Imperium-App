// Creating a session with a Ratio profile (PROFILE-PICK). A profile other than `native` is the
// user's own choice: the daemon takes it only from a process of the user's own on its local
// socket (`-32005` to anyone else, imperium-core `rpc/sessions.rs`), so inside the desktop app the
// create goes through the app's own connection (`runtime_user_call`, daemon/userCall.ts). That
// connection refuses, sending nothing, when the window is attached to another daemon than the one
// on this computer's local socket. A picked profile then goes on the window's own connection, and
// that computer decides (its `profile.remote`).
//
// When the profile is refused for that reason (the connection is not the user's own), the
// session is created on the native loop instead, named explicitly, and the refusal is returned so
// the app can show it: the session never runs a different profile, and the change is never silent.
// Any other refusal (a profile that does not compile, an unknown name) creates nothing.

import type { SessionCreateParams, SessionCreateResult } from "@imperium/protocol";

import { NATIVE } from "./profiles.ts";

/** A daemon call. */
export type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** The two connections: the webview's, and the app's own (null outside the desktop app, where user calls are ordinary calls). */
export type Callers = { readonly webview: Caller; readonly own: Caller | null };

export type Result<T, E> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: E };

/** What a create did. */
export type Created = {
  readonly created: SessionCreateResult;
  /** Whether it went through the app's own connection, which does not stay subscribed: the webview subscribes itself. */
  readonly viaOwn: boolean;
  /** Why the picked profile was not used (the daemon's or the app's words), when the session runs native instead. */
  readonly refused: string | null;
};

/** The daemon's `FORBIDDEN` (`-32005`): only the user's own process may do this. */
const FORBIDDEN = -32005;

/** The words of a rejection: its message, or whatever was thrown as text. */
export const rejectionText = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/**
 * Whether `error` refuses the call because the connection is not the user's own on the local
 * socket: the daemon's `-32005` (an `RpcError` with its code, or the app's own connection's text
 * `imperium-core returned error -32005: ...`), or the app refusing a window attached to another
 * daemon (`runtime_call.rs`, `attached_to_local`).
 */
export const notLocalRefusal = (error: unknown): boolean => {
  const code = typeof error === "object" && error !== null ? (error as { code?: unknown }).code : undefined;
  const text = rejectionText(error);
  return code === FORBIDDEN || /returned error -32005\b/.test(text) || /attached to another imperium-core/.test(text);
};

/** The refusal's own words, without the app's `imperium-core returned error <code>: ` prefix. */
export const refusalWords = (error: unknown): string => rejectionText(error).replace(/^imperium-core returned error -?\d+: /, "");

/** Settles `promise` as a Result, so the steps below compose without try/catch. */
const settle = <T,>(promise: Promise<T>): Promise<Result<T, unknown>> =>
  promise.then(
    (value) => ({ ok: true as const, value }),
    (error: unknown) => ({ ok: false as const, error }),
  );

/** Whether `harness` is a profile only the user may choose. */
const userChoice = (harness: string | undefined): boolean => harness !== undefined && harness.trim() !== NATIVE;

/** Whether the app's own connection sent nothing: the window is attached to another daemon. */
const attachedElsewhere = (error: unknown): boolean => /attached to another imperium-core/.test(rejectionText(error));

/**
 * Creates a session from `params`. `wide`: the environment's own permissions allow more, which is
 * also the user's own call. A refusal other than the not-local one comes back as the error.
 */
export async function createWithProfile(callers: Callers, params: SessionCreateParams, wide: boolean): Promise<Result<Created, unknown>> {
  const create = async (sent: SessionCreateParams, refused: string | null): Promise<Result<Created, unknown>> => {
    let own = (wide || userChoice(sent.profile)) && callers.own !== null ? callers.own : null;
    let answer = await settle((own ?? callers.webview).call<SessionCreateResult>("session.create", sent));
    // Another computer's sessions are the window's connection's to create, profile and all.
    if (!answer.ok && own !== null && !wide && attachedElsewhere(answer.error)) {
      own = null;
      answer = await settle(callers.webview.call<SessionCreateResult>("session.create", sent));
    }
    return answer.ok ? { ok: true, value: { created: answer.value, viaOwn: own !== null, refused } } : answer;
  };
  const first = await create(params, null);
  if (first.ok || !userChoice(params.profile) || !notLocalRefusal(first.error)) return first;
  return create({ ...params, profile: NATIVE }, refusalWords(first.error));
}
