import type { Attachment, BuiltinCommand, SendMode, SessionSkill } from "@imperium/protocol";

import { canSend as canSendAttachments, readyAttachments } from "../sessions/attachments";
import { composeWithComments, type ReviewComment } from "../sessions/comments";
import { composeMessage } from "../sessions/mentions";
import { builtinOf, parseSlash, skillInvocation } from "../sessions/slash";
import { canSend, type ComposerDraft } from "./composerSend";

export type ComposerSend = (text: string, mode: SendMode, attachments: Attachment[]) => Promise<boolean>;
/** `add_dir` is `/add-dir <folder>` and the footer's Add folder: not a turn, a session grant. */
export type ComposerCommand = (command: BuiltinCommand | "add_dir", args: string) => Promise<boolean>;

export function canSubmitComposer({ text, chips }: ComposerDraft, comments: readonly ReviewComment[]): boolean {
  return canSendAttachments(text, chips) || (comments.length > 0 && !chips.some((chip) => chip.state === "uploading"));
}

type Submission = {
  draft: ComposerDraft;
  mode: SendMode;
  skills: SessionSkill[] | null;
  comments: readonly ReviewComment[];
  offline: boolean;
  onSend: ComposerSend;
  onCommand?: ComposerCommand;
  onCommentsSent?: (ids: number[]) => void;
  clear: () => void;
  retain: () => void;
};

export function submitComposer({
  draft, mode, skills, comments, offline, onSend, onCommand, onCommentsSent, clear, retain,
}: Submission): void {
  if (!canSend(canSubmitComposer(draft, comments), offline)) return;
  const slash = draft.chips.length === 0 && comments.length === 0 ? parseSlash(draft.text) : null;
  const folder = draft.chips.length === 0 && comments.length === 0 ? /^\/add-dir\s+(.+)$/.exec(draft.text.trim())?.[1] : undefined;
  const invokesSkill = comments.length === 0 && skillInvocation(draft.text, skills ?? []) !== null;
  const result = slash && onCommand
    ? onCommand(builtinOf(slash.command), slash.rest)
    : folder && onCommand
      ? onCommand("add_dir", folder.trim())
      : onSend(
        composeWithComments(comments, composeMessage(draft.text, draft.chips)),
        invokesSkill ? "queue" : mode,
        readyAttachments(draft.chips),
      );
  clear();
  void result.then((delivered) => {
    if (!delivered) retain();
    else if (comments.length > 0) onCommentsSent?.(comments.map((comment) => comment.id));
  }, retain);
}
