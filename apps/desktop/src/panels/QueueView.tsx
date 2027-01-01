// The messages waiting for the agent, above the composer: a queued one can be edited, steered
// into the running turn or removed; the session panel and a subagent's view both show it.

import { CornerDownRight, Paperclip, Pencil, Trash } from "lucide-react";
import { useEffect, useState } from "react";
import type { QueuedMessage } from "@imperium/protocol";
import { IconButton } from "../components/IconButton";
import { editStillValid, queueActions, queueLabel, type QueueChange } from "../sessions/queue";

/**
 * Messages waiting for the agent, above the composer. A queued one can be edited, steered into
 * the running turn, or removed until it is delivered; one that is steering is shown in the
 * conversation immediately and can only be removed.
 */
export function QueueView({
  queue,
  busy,
  onChange,
}: {
  queue: QueuedMessage[];
  busy: boolean;
  onChange: (id: string, change: QueueChange) => void;
}) {
  const [editing, setEditing] = useState<{ id: string; text: string } | null>(null);
  // Another window (or the agent) may steer, deliver, or remove the message being edited.
  useEffect(() => {
    if (editing && !editStillValid(queue, editing.id)) setEditing(null);
  }, [queue, editing]);
  const save = () => {
    if (!editing) return;
    const text = editing.text.trim();
    if (text) onChange(editing.id, { kind: "edit", text });
    setEditing(null);
  };
  return (
    <ol className="queue" aria-label="Queued messages">
      {queue.map((message) => {
        const actions = queueActions(message, busy);
        const isEditing = editing?.id === message.id;
        return (
          <li key={message.id} className={message.steer ? "steer" : undefined}>
            <span className="queue-kind">{queueLabel(message)}</span>
            {isEditing ? (
              <input
                className="field"
                aria-label="Edit queued message"
                autoFocus
                value={editing.text}
                onChange={(event) => setEditing({ id: message.id, text: event.target.value })}
                onKeyDown={(event) => {
                  if (event.key === "Enter") save();
                  if (event.key === "Escape") setEditing(null);
                }}
                onBlur={save}
              />
            ) : (
              <span className="queue-text" title={message.text}>
                {(message.attachments?.length ?? 0) > 0 && (
                  <span
                    className="queue-attachments muted"
                    title={message.attachments?.map((attachment) => attachment.name).join("\n")}
                  >
                    <Paperclip aria-hidden="true" /> {message.attachments?.length}{" "}
                  </span>
                )}
                {message.text}
              </span>
            )}
            <span className="buttons">
              {actions.includes("edit") && !isEditing && (
                <IconButton
                  icon={Pencil}
                  label="Edit queued message"
                  size="sm"
                  className="row-tool"
                  onClick={() => setEditing({ id: message.id, text: message.text })}
                />
              )}
              <IconButton
                icon={Trash}
                label="Remove queued message"
                variant="danger"
                size="sm"
                className="row-tool"
                onClick={() => onChange(message.id, { kind: "remove" })}
              />
              {actions.includes("steer") && (
                <button
                  type="button"
                  className="ghost small steer"
                  onClick={() => onChange(message.id, { kind: "steer" })}
                  aria-label="Steer the running turn with this message"
                  title="Steer: interrupt the current model request and show this in the conversation"
                >
                  <CornerDownRight aria-hidden="true" /> Steer
                </button>
              )}
            </span>
          </li>
        );
      })}
    </ol>
  );
}
