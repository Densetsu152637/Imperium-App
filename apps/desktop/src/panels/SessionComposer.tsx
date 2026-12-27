import type { DaemonClient } from "@imperium/client";

import { comments } from "../sessions/comments";
import { player } from "../sessions/player";
import { useSessionComments } from "./CommentLayer";
import { Composer } from "./Composer";
import type { ComposerCommand, ComposerSend } from "./composerDelivery";

type Props = {
  sessionId: string;
  busy: boolean;
  hidden: boolean;
  client: DaemonClient | null;
  enterSends: boolean;
  onSend: ComposerSend;
  onCommand?: ComposerCommand;
  onFollow: () => void;
  prefill?: { text: string; nonce: number } | null;
  offline: boolean;
};

export function SessionComposer({ sessionId, enterSends, onSend, onCommand, onFollow, ...props }: Props) {
  const pendingComments = useSessionComments(sessionId);
  return (
    <Composer
      {...props}
      sessionId={sessionId}
      placeholder={composerHint(enterSends, props.busy)}
      comments={pendingComments}
      onRemoveComment={(id) => comments.remove(sessionId, id)}
      onCommentsSent={(ids) => comments.drop(sessionId, ids)}
      onSend={(text, mode, attachments) => {
        player.stop();
        onFollow();
        return onSend(text, mode, attachments);
      }}
      onCommand={onCommand && ((command, args) => {
        player.stop();
        onFollow();
        return onCommand(command, args);
      })}
    />
  );
}

/** The composer's placeholder: what Enter does now, and how to steer while a turn runs. */
function composerHint(enterSends: boolean, busy: boolean): string {
  const key = enterSends ? "Enter" : "Ctrl+Enter";
  const newline = enterSends ? "Shift+Enter" : "Enter";
  return busy
    ? `${key} queues for after this turn · Steer a queued message to send it now (or Ctrl+Shift+Enter)`
    : `Message the agent (${key} to send, ${newline} for a new line)`;
}
