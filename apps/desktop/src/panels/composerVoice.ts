import { useCallback, useEffect, useRef, useState } from "react";
import type { VoiceTranscribeResult } from "@imperium/protocol";
import { readBase64 } from "../sessions/attachments";
import type { DaemonClient } from "@imperium/client";
import type { useSettings } from "../settings/settings";
import {
  Recorder,
  insertTranscript,
  isPttPress,
  isPttRelease,
  microphoneError,
  pttStep,
  transcribeError,
  type PttEvent,
  type PttState,
} from "../sessions/voice";
import type { RefObject } from "react";
import type { Next } from "../sessions/keptDrafts";


type VoiceInputs = {
  client: DaemonClient | null;
  hidden: boolean;
  shortcut: ReturnType<typeof useSettings>["pushToTalkKey"];
  field: RefObject<HTMLTextAreaElement | null>;
  root: RefObject<HTMLDivElement | null>;
  setDraft: (next: Next<string>) => void;
};

/** Owns a recording and the keyed draft setter captured when it starts. */
export function useComposerVoice({ client, hidden, shortcut, field, root, setDraft }: VoiceInputs) {
  const [ptt, setPtt] = useState<PttState>({ phase: "idle" });
  const [now, setNow] = useState(Date.now());
  const pttRef = useRef(ptt);
  const recorder = useRef(new Recorder());
  const starting = useRef<Promise<void> | null>(null);
  // Where a recording's text goes: the message box it was started in.
  const recordInto = useRef(setDraft);

  const transcribe = useCallback(async () => {
    try {
      await starting.current;
      const audio = await recorder.current.stop();
      if (!client) throw new Error("Not connected to the daemon");
      const result = await client.call<VoiceTranscribeResult>("voice.transcribe", {
        audio: await readBase64(audio),
        mime: audio.type || "audio/webm",
      });
      const caret = field.current?.selectionStart ?? Number.MAX_SAFE_INTEGER;
      recordInto.current((current) => {
        const next = insertTranscript(current, caret, result.text);
        requestAnimationFrame(() => {
          field.current?.focus();
          field.current?.setSelectionRange(next.caret, next.caret);
        });
        return next.text;
      });
      dispatch({ type: "done" });
    } catch (error) {
      dispatch({ type: "failed", message: transcribeError(error) });
    }
    // `dispatch` (declared below) reads only refs, so this need not change with it.
  }, [client]);

  const dispatch = useCallback(
    (event: PttEvent) => {
      const { state, effect } = pttStep(pttRef.current, event);
      pttRef.current = state;
      setPtt(state);
      if (effect === "start") {
        recordInto.current = setDraft;
        starting.current = recorder.current.start().catch((error) => {
          recorder.current.discard();
          dispatch({ type: "failed", message: microphoneError(error) });
        });
      } else if (effect === "stop-and-transcribe") {
        void transcribe();
      } else if (effect === "discard") {
        void Promise.resolve(starting.current).then(() => recorder.current.discard());
      }
    },
    [transcribe, setDraft],
  );

  usePushToTalkKeys({ hidden, shortcut, root, pttRef, dispatch });

  // The elapsed time ticks while recording.
  useEffect(() => {
    if (ptt.phase !== "recording") return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [ptt.phase]);

  // Leaving the session (or closing the panel) stops any recording.
  useEffect(() => {
    const current = recorder.current;
    return () => current.discard();
  }, []);


  return { ptt, now, pttRef, dispatch };
}

type TalkKeys = Pick<VoiceInputs, "hidden" | "shortcut" | "root"> & {
  pttRef: RefObject<PttState>;
  dispatch: (event: PttEvent) => void;
};

function usePushToTalkKeys({ hidden, shortcut, root, pttRef, dispatch }: TalkKeys) {
  // The key works while focus is in this composer's session panel.
  useEffect(() => {
    if (hidden) return;
    const ours = () => {
      const panel = root.current?.closest(".session");
      return !!panel && panel.contains(document.activeElement);
    };
    const down = (event: KeyboardEvent) => {
      if (event.key === "Escape" && (pttRef.current.phase === "recording" || pttRef.current.phase === "error")) {
        event.preventDefault();
        event.stopPropagation();
        dispatch({ type: "cancel" });
        return;
      }
      if (!isPttPress(event, shortcut) || !ours()) return;
      event.preventDefault();
      if (!event.repeat) dispatch({ type: "press", at: Date.now() });
    };
    const up = (event: KeyboardEvent) => {
      if (pttRef.current.phase === "recording" && isPttRelease(event, shortcut)) {
        event.preventDefault();
        dispatch({ type: "release", at: Date.now() });
      }
    };
    window.addEventListener("keydown", down, true);
    window.addEventListener("keyup", up, true);
    return () => {
      window.removeEventListener("keydown", down, true);
      window.removeEventListener("keyup", up, true);
    };
  }, [dispatch, hidden, shortcut]);
}
