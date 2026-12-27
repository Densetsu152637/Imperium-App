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

/** Only after the user accepted the disclosure. The browser flow: the app runs on a desktop. */
export const startSignIn = (caller: Caller) =>
  caller.call<CloudSignInStarted>("cloud.sign_in_start", { flow: "loopback", accepted_disclosure: true });

/** `confirm` stores the key (`true`) or declines and revokes it (`false`); omitted it only asks. */
export const pollSignIn = (caller: Caller, id: string, confirm?: boolean) =>
  caller.call<CloudSignInPollResult>("cloud.sign_in_poll", { sign_in_id: id, ...(confirm === undefined ? {} : { confirm }) });

export const signOut = (caller: Caller) => caller.call<CloudSignOutResult>("cloud.sign_out", {});
