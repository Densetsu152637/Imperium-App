// The session composer: the message box with its attachments and push-to-talk.
//
// Files come in by the paperclip button, by pasting, or by dropping them on the composer (in the
// desktop app the window reports dropped paths; in a browser the files themselves are uploaded).
// Each is staged with `session.attach` and shows as a chip until the message is sent or the chip
// removed. Holding the push-to-talk key (Settings → Chat) or pressing the mic button records speech;
// releasing it transcribes into the message box (`voice.transcribe`) without sending, and Esc
// cancels. Typing `@` opens a picker over the session's files (`session.files`): the chosen path goes
// into the message and the file becomes a chip, staged like any attachment but refused by the daemon
// when it is outside the session's folders. A slash command (`/init`, `/code-review`,
// `/security-review`) is not sent as text but asks the daemon to run it (`onCommand`). Typing `/` at
// the start opens a picker over those commands and the session's skills (`session.skills`); a skill
// (`/<skill> [arguments]`) is sent as an ordinary message, which the daemon expands, and always
// queued, since it starts a turn of its own.

import { useEffect, useRef, useState, type RefObject } from "react";
import type { SendMode } from "@imperium/protocol";
import { removeChip } from "../sessions/attachments";
import { ComposerChips } from "../components/AttachmentChips";
import { CommentList } from "../components/CommentList";
import type { ReviewComment } from "../sessions/comments";
import type { DaemonClient } from "@imperium/client";
import { useSettings } from "../settings/settings";
import { kept } from "../sessions/keptDrafts";
import { useKept } from "../sessions/useKept";
import { withoutMention } from "../sessions/mentions";
import { failedDraftsKey, NO_CHIPS, NO_FAILED_DRAFTS, restoreFailedDraft, retainFailedDraft } from "./composerSend";
import { Notice } from "@imperium/ui";
import { canSubmitComposer, submitComposer, type ComposerCommand, type ComposerSend } from "./composerDelivery";
import { ComposerRecovery } from "./ComposerRecovery";
import { useComposerAttachments } from "./composerAttachments";
import { useComposerCompletions } from "./composerCompletions";
import { ComposerForm, ComposerVoiceStatus } from "./ComposerForm";
import { useComposerVoice } from "./composerVoice";

type Props = {
  sessionId: string;
  /** Whose unsent message this box holds; the session's by default. */
  draftKey?: string;
  busy: boolean;
  hidden: boolean;
  client: DaemonClient | null;
  placeholder: string;
  onSend: ComposerSend;
  /** The session's pending comments on the assistant's replies, listed above the message box and sent with it. */
  comments?: readonly ReviewComment[];
  onRemoveComment?: (id: number) => void;
  /** The comments a send carried went through: drop them. */
  onCommentsSent?: (ids: number[]) => void;
  /** A slash command, with what followed it; without it (a subagent's view) it is an ordinary message. */
  onCommand?: ComposerCommand;
  /** Text to put in the message box (a message branched from, to edit); `nonce` repeats it. */
  prefill?: { text: string; nonce: number } | null;
  /** The daemon is unreachable: Send is disabled and says why. */
  offline?: boolean;
};

export function Composer({
  sessionId,
  draftKey = sessionId,
  busy,
  hidden,
  client,
  placeholder,
  onSend,
  comments = [],
  onRemoveComment,
  onCommentsSent,
  onCommand,
  prefill = null,
  offline = false,
}: Props) {
  const settings = useSettings();
  const [draft, setDraft] = useKept(draftKey, "");
  const [chips, setChips] = useKept(`${draftKey}:chips`, NO_CHIPS);
  const [failedDrafts] = useKept(failedDraftsKey(draftKey), NO_FAILED_DRAFTS);
  const [dragging, setDragging] = useState(false);
  const [dropRefused, setDropRefused] = useState(false);
  const field = useRef<HTMLTextAreaElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const picker = useRef<HTMLInputElement>(null);


  const completions = useComposerCompletions({
    draft, chips, sessionId, client, field, setDraft, setChips,
    stage: (...args) => attachments.stage(...args),
  });
  useComposerPrefill({ prefill, draftKey, setDraft, field });

  const attachments = useComposerAttachments({ sessionId, client, setChips, hidden, setDragging, root, picker, onRefused: () => setDropRefused(true) });
  const voice = useComposerVoice({ client, hidden, shortcut: settings.pushToTalkKey, field, root, setDraft, sessionId });
  const { attachFiles, choose } = attachments;
  // ---- Sending ----

  const currentDraft = { text: draft, chips };
  const ready = canSubmitComposer(currentDraft, comments);
  const send = (mode: SendMode = "queue") =>
    submitComposer({
      draft: currentDraft,
      mode,
      skills: completions.skills,
      comments,
      offline,
      onSend,
      onCommand,
      onCommentsSent,
      clear: () => {
        setDraft("");
        setChips([]);
      },
      retain: () => retainFailedDraft(kept, draftKey, currentDraft),
    });
  return (
    <div
      ref={root}
      className={`composer-area${dragging ? " dragging" : ""}`}
      hidden={hidden}
      onDragOver={(event) => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragging(false);
      }}
      onDrop={(event) => {
        if (event.dataTransfer.files.length === 0) return;
        event.preventDefault();
        setDragging(false);
        attachFiles([...event.dataTransfer.files]);
      }}
    >
      <ComposerVoiceStatus {...voice} />
      <ComposerRecovery
        count={failedDrafts.length}
        draft={currentDraft}
        onRestore={() => {
          if (restoreFailedDraft(kept, draftKey)) field.current?.focus();
        }}
      />
      {dropRefused && attachments.blocked !== null && (
        <Notice tone="info" action={<button type="button" className="small" onClick={() => setDropRefused(false)}>Dismiss</button>}>
          {attachments.blocked}
        </Notice>
      )}
      <CommentList comments={comments} onRemove={(id) => onRemoveComment?.(id)} />
      <ComposerChips
        chips={chips}
        onRemove={(key) => {
          const gone = chips.find((chip) => chip.key === key);
          if (gone?.mention) setDraft((current) => withoutMention(current, gone.mention ?? ""));
          gone?.cancel?.();
          setChips((all) => removeChip(all, key));
        }}
      />
      <ComposerForm
        {...{ field, picker, draft, placeholder, completions, setDraft, attachFiles, choose, send, voice,
          settings, busy, ready, offline, attachBlocked: attachments.blocked }}
      />
    </div>
  );
}

type PrefillInputs = {
  prefill: Props["prefill"];
  draftKey: string;
  setDraft: (text: string) => void;
  field: RefObject<HTMLTextAreaElement | null>;
};

function useComposerPrefill({ prefill, draftKey, setDraft, field }: PrefillInputs) {
  // A message branched from comes back for editing.
  useEffect(() => {
    // Applied once: coming back to the session must not overwrite the edited message.
    if (!prefill || kept.read(`${draftKey}:prefill`, 0) === prefill.nonce) return;
    kept.write(`${draftKey}:prefill`, prefill.nonce, 0);
    setDraft(prefill.text);
    requestAnimationFrame(() => field.current?.focus());
  }, [prefill?.nonce]);
}
