// Commenting on the assistant's replies, as in a review tool. Select text inside one assistant
// message and a "Comment" button appears by the selection; it opens an input anchored there
// (Enter adds the comment, Escape cancels). While a comment is being written or pending, its
// excerpt stays highlighted (the CSS Custom Highlight API, which marks the text without changing
// the page's elements). The comments themselves are listed by the composer and sent with the
// next message (sessions/comments.ts). A selection in a user message, in tool output, or across
// messages offers nothing.

import { MessageSquarePlus } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { createPortal } from "react-dom";

import { commentableMessage, comments, isCommentable } from "../sessions/comments.ts";
import { sequence } from "../shared/cell.ts";
import { canUseCommentTranscript, observeCommentAvailability, observeCommentPosition } from "./commentPlacement.ts";

/** Marks an assistant message's element: the only place a selection can be commented on. */
export const COMMENT_TARGET = "data-comment-message";

const HIGHLIGHT = "review-comment";

/** The highlighted ranges: each pending comment's excerpt, and the one being written (`DRAFT`). */
const ranges = new Map<number, { session: string; range: Range }>();
const DRAFT = -1;

const supportsHighlights = () => typeof CSS !== "undefined" && "highlights" in CSS && typeof Highlight !== "undefined";

/** Marks the ranges of `session`'s comments (other sessions' are not on screen). */
function paint(session: string): void {
  if (!supportsHighlights()) return;
  const shown = [...ranges.values()].filter((entry) => entry.session === session).map((entry) => entry.range);
  if (shown.length === 0) CSS.highlights.delete(HIGHLIGHT);
  else CSS.highlights.set(HIGHLIGHT, new Highlight(...shown));
}

/** The pending comments of a session, following the store. */
export function useSessionComments(sessionId: string) {
  return useSyncExternalStore(comments.subscribe, () => comments.get(sessionId));
}

const elementOf = (node: Node | null) => (node instanceof Element ? node : (node?.parentElement ?? null));

/** The assistant message element holding `node`, if any. */
const messageOf = (node: Node | null) => elementOf(node)?.closest(`[${COMMENT_TARGET}]`) ?? null;

/** A stable id per message element, for `commentableMessage`. */
const messageIds = new WeakMap<Element, string>();
const nextMessage = sequence();
const idOf = (element: Element | null): string | null => {
  if (!element) return null;
  let id = messageIds.get(element);
  if (id === undefined) messageIds.set(element, (id = `message-${nextMessage()}`));
  return id;
};

type Pending = { range: Range; excerpt: string; message: Element; session: string };

/** Get a copy of the current commentable selection, with its originating message and session. */
function commentableSelection(container: HTMLElement | null, session: string): Pending | null {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed || !canUseCommentTranscript(container)) return null;
  const range = selection.getRangeAt(0);
  const message = messageOf(range.startContainer);
  if (!message || !container.contains(message)) return null;
  // WebKit's selection.toString can be empty for a selection made without focus.
  const text = range.toString();
  const found = commentableMessage(idOf(message), idOf(messageOf(range.endContainer)), text);
  return found === null ? null : { range: range.cloneRange(), excerpt: text.trim(), message, session };
}

function sameSelection(offer: Pending, selected: Pending): boolean {
  return offer.message === selected.message
    && offer.excerpt === selected.excerpt
    && offer.range.startContainer === selected.range.startContainer
    && offer.range.startOffset === selected.range.startOffset
    && offer.range.endContainer === selected.range.endContainer
    && offer.range.endOffset === selected.range.endOffset;
}

type CommentControlsProps = {
  selection: Pending;
  container: RefObject<HTMLElement | null>;
  writing: boolean;
  text: string;
  onOpen: () => void;
  onChange: (text: string) => void;
  onCancel: () => void;
  onAdd: () => void;
};

function CommentControls({ selection, container, writing, text, onOpen, onChange, onCancel, onAdd }: CommentControlsProps) {
  const button = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLFormElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const [available, setAvailable] = useState(false);

  useLayoutEffect(() => {
    const transcript = container.current;
    if (!transcript) return;
    return observeCommentAvailability(transcript, (canInteract) => {
      const overlay = popup.current ?? button.current;
      // Prevent focus while React processes the availability change.
      if (overlay) overlay.inert = !canInteract;
      setAvailable(canInteract);
    });
  }, [container]);

  useLayoutEffect(() => {
    const overlay = writing ? popup.current : button.current;
    const transcript = container.current;
    if (!available || !overlay || !transcript) return;
    return observeCommentPosition(overlay, selection.range, transcript, selection.message);
  }, [available, container, selection, writing]);

  useLayoutEffect(() => {
    // Only opening the draft moves focus. Restoring the pane leaves focus where it is.
    if (writing) input.current?.focus({ preventScroll: true });
  }, [writing]);

  if (!available) return null;
  // Fixed descendants of a contained panel can still be clipped by its rail in WebKit.
  return createPortal(writing ? (
    <form
      ref={popup}
      className="comment-popup"
      role="group"
      aria-label="Comment on selection"
      onSubmit={(event) => {
        event.preventDefault();
        onAdd();
      }}
    >
      <input
        ref={input}
        type="text"
        aria-label="Comment"
        placeholder="Comment on this…"
        value={text}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            onCancel();
          }
        }}
      />
    </form>
  ) : (
    <button
      ref={button}
      type="button"
      className="comment-button"
      // Keeps the selection while the button is pressed.
      onMouseDown={(event) => event.preventDefault()}
      onClick={onOpen}
    >
      <MessageSquarePlus aria-hidden="true" /> Comment
    </button>
  ), document.body);
}

/** Offers a comment on a selection in this session and keeps its excerpt highlighted while pending. */
export function CommentLayer({ sessionId, container }: { sessionId: string; container: RefObject<HTMLElement | null> }) {
  const [offer, setOffer] = useState<Pending | null>(null);
  const [draft, setDraft] = useState<Pending | null>(null);
  const [text, setText] = useState("");
  const writing = draft?.session === sessionId ? draft : null;
  const shown = writing ?? (offer?.session === sessionId ? offer : null);
  const current = useRef({ sessionId, writing: false });

  useLayoutEffect(() => {
    current.current = { sessionId, writing: writing !== null };
  }, [sessionId, writing]);

  useEffect(() => {
    const update = () => {
      if (!current.current.writing) setOffer(commentableSelection(container.current, current.current.sessionId));
    };
    document.addEventListener("selectionchange", update);
    // A selection made before this effect ran has already had its event (#853).
    update();
    return () => document.removeEventListener("selectionchange", update);
  }, [container]);

  const pending = useSessionComments(sessionId);
  useEffect(() => {
    const live = new Set(pending.map((comment) => comment.id));
    for (const [id, entry] of ranges) if (id !== DRAFT && entry.session === sessionId && !live.has(id)) ranges.delete(id);
    paint(sessionId);
  }, [pending, sessionId]);
  useEffect(() => {
    return () => {
      if (ranges.get(DRAFT)?.session === sessionId) ranges.delete(DRAFT);
      paint(sessionId);
      setDraft(null);
      setOffer(null);
      setText("");
    };
  }, [sessionId]);

  const cancel = () => {
    ranges.delete(DRAFT);
    paint(sessionId);
    setDraft(null);
    setOffer(null);
    setText("");
  };

  const open = () => {
    if (!shown || writing) return;
    const selected = commentableSelection(container.current, sessionId);
    if (!selected || !sameSelection(shown, selected)) {
      setOffer(selected);
      return;
    }
    current.current.writing = true;
    ranges.set(DRAFT, { session: sessionId, range: shown.range });
    paint(sessionId);
    setDraft(shown);
    setOffer(null);
    setText("");
  };

  const add = () => {
    if (!writing || !isCommentable(text) || !canUseCommentTranscript(container.current)) return;
    const comment = comments.add(sessionId, writing.excerpt, text);
    ranges.delete(DRAFT);
    ranges.set(comment.id, { session: sessionId, range: writing.range });
    paint(sessionId);
    setDraft(null);
    setText("");
    window.getSelection()?.removeAllRanges();
  };

  return shown && (
    <CommentControls
      selection={shown}
      container={container}
      writing={writing !== null}
      text={text}
      onOpen={open}
      onChange={setText}
      onCancel={cancel}
      onAdd={add}
    />
  );
}
