// What the app may offer for a session and another of the user's computers. The daemon decides
// everything; this only maps what it said (the session's away mark and `handover.status`) to the
// actions, and offers nothing it has not said. A lost connection changes neither, so the away
// state stays with the same offers.

import type { HandoverStatusResult, SessionAway } from "@imperium/protocol";

import { plain } from "../shared/plainText.ts";

export type HandoverOffer =
  | "start" // Continue on another computer
  | "finish" // the far side has not said it runs the session
  | "open_there"
  | "bring_back"
  | "branch_here"
  | "erase_copy"
  | "keep_branch"
  | "keep_all";

export type HandoverView = {
  /** The line the user reads, or null for a session that was never handed over. */
  headline: string | null;
  offers: HandoverOffer[];
  /** What did not come back, listed before the user agrees to erase the other copy. */
  unreturned: string[];
  question: string | null;
};

export const BRANCH_WARNING =
  "The other copy may still be working. Actions outside the files (a push, a message sent) could then happen twice.";

export const UNSUPPORTED = "This Imperium Core cannot hand sessions to another computer.";

/** Whether an error says the daemon has no hand-over at all. */
export const noHandover = (error: unknown): boolean =>
  /method.?not.?found|unknown method|-32601/i.test(error instanceof Error ? error.message : String(error));

export function handoverView(away: SessionAway | null | undefined, status: HandoverStatusResult | null): HandoverView {
  const computer = plain(away?.computer ?? status?.computer ?? "").trim() || "another computer";
  const question = status?.question ? plain(status.question) : null;
  const unreturned = (status?.unreturned ?? []).map((line) => plain(line));
  const view = (headline: string | null, offers: HandoverOffer[]): HandoverView => ({ headline, offers, unreturned, question });
  // A restored backup: the user waits, or continues them as branches, once for all.
  if (question) return view(`Runs on ${computer}`, ["keep_branch", "keep_all"]);
  if (away) {
    if (away.state === "returned" || away.state === "closed") return view(`Copy still on ${computer}`, ["erase_copy"]);
    const offers: HandoverOffer[] = ["open_there", "bring_back", "branch_here"];
    if (away.state === "receiving") return view(`Not confirmed by ${computer}`, ["finish", ...offers]);
    return view(away.state === "frozen" ? `Stopped on ${computer}, waiting to come back` : `Runs on ${computer}`, offers);
  }
  const start: HandoverOffer[] = status?.start_unavailable ? [] : ["start"];
  if (status?.state === "returned") return view(`Copy still on ${computer}`, ["erase_copy", ...start]);
  return view(null, start);
}
