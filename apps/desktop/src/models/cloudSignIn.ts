// The sign-in to Imperium Cloud: what the user must read first, and the calls of one sign-in.

import type { CloudSignInPollResult, CloudSignInStarted, CloudSignOutResult } from "@imperium/protocol";

import type { Caller } from "../daemon/userCall.ts";

/** The same text the CLI prints (crates/imperium-cli/src/cloud.rs; a test keeps them equal). */
export const DISCLOSURE = [
  "Imperium Cloud is optional. Local models stay the default and never use it.",
  "When you pick an `imperium:` model, everything in that conversation's context (your messages, files and tool output the agent read, images) is sent to Imperium Cloud and to the provider that serves the model. The route's provider is shown on the model's row.",
  "Imperium Cloud does not store the content. It stores usage metadata and payment records; see the privacy policy in the web portal.",
  "What the provider does with it follows the data policy you choose in the web portal.",
  "Spending is limited by your caps, which only you can raise.",
];

/** Only after the user accepted the disclosure. The browser flow unless the user asked for a code. */
export const startSignIn = (caller: Caller, flow: "loopback" | "device" = "loopback") =>
  caller.call<CloudSignInStarted>("cloud.sign_in_start", { flow, accepted_disclosure: true });

/** `confirm` stores the key (`true`) or declines and revokes it (`false`); omitted it only asks. */
export const pollSignIn = (caller: Caller, id: string, confirm?: boolean) =>
  caller.call<CloudSignInPollResult>("cloud.sign_in_poll", { sign_in_id: id, ...(confirm === undefined ? {} : { confirm }) });

export const signOut = (caller: Caller) => caller.call<CloudSignOutResult>("cloud.sign_out", {});

/** Where the sign-in dialog is: the terms, the browser, the question, or an end with a way on. */
export type SignInStep = "terms" | "browser" | "confirm" | "ended";

export function signInStep(started: CloudSignInStarted | null, poll: CloudSignInPollResult | null, ended: string | null): SignInStep {
  if (ended !== null) return "ended";
  if (!started) return "terms";
  return poll?.state === "awaiting_confirmation" && poll.account ? "confirm" : "browser";
}

/** Why a finished poll ends the sign-in without an account; null while it goes on or succeeded. */
export function pollEnd(poll: CloudSignInPollResult): string | null {
  if (poll.state === "declined") return "Nothing was stored on this computer.";
  if (poll.state === "failed") return poll.message ?? "Sign-in failed.";
  return null;
}

/** The address the browser is sent to: the authorization page, or the code's page. */
export const signInLink = (started: CloudSignInStarted): string | null =>
  started.authorization_url ?? started.verification_uri_complete ?? started.verification_uri;

/** The time left, as words for the dialog. */
export function timeLeft(seconds: number): string {
  if (seconds <= 0) return "No time left";
  return `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")} left`;
}

/** What the dialog announces on reaching a step. */
export function stepTitle(step: SignInStep, poll: CloudSignInPollResult | null): string {
  if (step === "terms") return "Before you continue: what is sent and stored";
  if (step === "browser") return "Finish in your browser";
  if (step === "confirm" && poll?.account) return `Signed in as ${poll.account.email} with ${poll.account.provider}`;
  return "Sign-in did not finish";
}
