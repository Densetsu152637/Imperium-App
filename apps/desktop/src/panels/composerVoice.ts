import { useCallback, useEffect, useRef, useState } from "react";
import type { ConfigDescribeResult, VoiceTranscribeResult } from "@imperium/protocol";
import { readBase64 } from "../sessions/attachments";
import type { DaemonClient } from "@imperium/client";
import type { useSettings } from "../settings/settings";
import { Recorder, onWindowClose } from "../sessions/capture";
import { sendWithConsent, type ConsentAsk, type ConsentChoice } from "../sessions/voiceConsent";
import { callGated, wideningCaller } from "../daemon/userCall";
import { needsInstall, type NeedsInstall } from "../sessions/speechInstall";
import type { VoiceStatusResult, VoiceTargetResult } from "@imperium/protocol";
import { languageRefusal } from "../sessions/dictation";
import { startPartials } from "../sessions/partials";
import {
  DEFAULT_VOICE_INPUT,
  insertTranscript,
  isPttPress,
  isPttRelease,
  microphoneError,
  pttStep,
  transcribeError,
  voiceInput,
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
  /** The session the composer shows: switching ends any recording. */
  sessionId?: string | null;
};

/** Owns a recording and the keyed draft setter captured when it starts. */
export function useComposerVoice({ client, hidden, shortcut, field, root, setDraft, sessionId }: VoiceInputs) {
  const [ptt, setPtt] = useState<PttState>({ phase: "idle" });
  const [now, setNow] = useState(Date.now());
  const pttRef = useRef(ptt);
  const recorder = useRef(new Recorder());
  const starting = useRef<Promise<void> | null>(null);
  // Where a recording's text goes: the message box it was started in.
  const recordInto = useRef(setDraft);
  const input = useRef(DEFAULT_VOICE_INPUT);
  const [notice, setNotice] = useState<string | null>(null);
  const [needs, setNeeds] = useState<NeedsInstall | null>(null);

  // The consent card, while the daemon's refusal waits for the user's answer.
  const [consent, setConsent] = useState<{ ask: ConsentAsk; answer: (choice: ConsentChoice) => void } | null>(null);
  const choose = useCallback(
    (ask: ConsentAsk) =>
      new Promise<ConsentChoice>((resolve) => {
        setConsent({
          ask,
          answer: (choice) => {
            setConsent(null);
            // The card goes away with the focus in it.
            field.current?.focus();
            resolve(choice);
          },
        });
      }),
    [field],
  );

  // Where the recording in flight is being transcribed, for the status line.
  const [sentTo, setSentTo] = useState<VoiceTargetResult | null>(null);

  // What dictation will use, read ahead so a press can refuse before the microphone opens.
  const [status, setStatus] = useState<VoiceStatusResult | null>(null);
  const statusRef = useRef<VoiceStatusResult | null>(null);
  const readStatus = useCallback(() => {
    void client
      ?.call<VoiceStatusResult>("voice.status", {})
      .then((next) => {
        statusRef.current = next ?? null;
        setStatus(statusRef.current);
      })
      .catch(() => {});
  }, [client]);
  const setLanguage = useCallback(
    (value: string) => {
      if (!client) return;
      // `voice.language` is the user's own setting, so it is written as the user.
      void wideningCaller(client)
        .call("config.set", { key: "voice.language", value })
        .then(readStatus)
        .catch((error: unknown) => setNotice(error instanceof Error ? error.message : String(error)));
    },
    [client, readStatus],
  );

  // Text of the recording so far: shown beside the draft, never put into it.
  const [provisional, setProvisional] = useState("");
  // The final text, announced once.
  const [announced, setAnnounced] = useState("");

  const readInput = useCallback(() => {
    void client
      ?.call<ConfigDescribeResult>("config.describe", {})
      .then(({ entries }) => {
        input.current = voiceInput(entries);
      })
      .catch(() => {});
    readStatus();
  }, [client, readStatus]);
  useEffect(() => {
    readInput();
    window.addEventListener("focus", readInput);
    return () => window.removeEventListener("focus", readInput);
  }, [readInput]);

  const transcribe = useCallback(async () => {
    try {
      await starting.current;
      const audio = await recorder.current.stop();
      if (!client) throw new Error("Not connected to the daemon");
      const recording = { audio: await readBase64(audio), mime: audio.type || "audio/wav" };
      const result = await sendWithConsent({
        kind: "audio",
        visible: document.visibilityState === "visible",
        send: async () => {
          // Read before each send, so a switch back to local never names a host.
          setSentTo(
            await client.call<VoiceTargetResult>("voice.target", { kind: "audio" }).catch(() => null),
          );
          return client.call<VoiceTranscribeResult>("voice.transcribe", recording);
        },
        target: () => client.call<VoiceTargetResult>("voice.target", { kind: "audio" }),
        choose,
        grant: (params) => callGated(client, "voice.consent_grant", params),
      });
      if (result === null) {
        dispatch({ type: "done" });
        return;
      }
      const caret = field.current?.selectionStart ?? Number.MAX_SAFE_INTEGER;
      recordInto.current((current) => {
        const next = insertTranscript(current, caret, result.text);
        requestAnimationFrame(() => {
          field.current?.focus();
          field.current?.setSelectionRange(next.caret, next.caret);
        });
        return next.text;
      });
      setAnnounced(result.text);
      dispatch({ type: "done" });
    } catch (error) {
      setNeeds(needsInstall(error));
      dispatch({ type: "failed", message: transcribeError(error) });
    }
    // `dispatch` (declared below) reads only refs, so this need not change with it.
  }, [client, choose]);

  const dispatch = useCallback(
    (event: PttEvent) => {
      const { state, effect } = pttStep(pttRef.current, event, input.current.mode);
      pttRef.current = state;
      setPtt(state);
      if (effect === "start") {
        recordInto.current = setDraft;
        setNotice(null);
        setAnnounced("");
        const refusal = languageRefusal(statusRef.current);
        readInput();
        if (refusal) {
          dispatch({ type: "failed", message: refusal });
          return;
        }
        const lost = () => dispatch({ type: "failed", message: "The microphone stopped. Nothing was sent." });
        starting.current = recorder.current.start(lost).catch((error) => {
          dispatch({ type: "failed", message: microphoneError(error) });
        });
      } else if (effect === "stop-and-transcribe") {
        void transcribe();
      } else if (effect === "discard") {
        // At once: a permission answered later opens nothing (the recorder counts releases).
        recorder.current.discard();
      }
    },
    [transcribe, setDraft, readInput],
  );

  usePushToTalkKeys({ hidden, shortcut, root, pttRef, dispatch });

  // A toggled recording stops by itself at the time limit.
  useEffect(() => {
    if (ptt.phase !== "recording" || input.current.mode !== "toggle") return;
    const { maxSeconds } = input.current;
    const timer = window.setTimeout(
      () => {
        setNotice(`Recording stopped after ${maxSeconds} seconds (the longest allowed).`);
        dispatch({ type: "stop", at: Date.now() });
      },
      Math.max(0, ptt.since + maxSeconds * 1000 - Date.now()),
    );
    return () => window.clearTimeout(timer);
  }, [ptt, dispatch]);

  // The elapsed time ticks while recording.
  useEffect(() => {
    if (ptt.phase !== "recording") return;
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, [ptt.phase]);

  // Provisional text while recording; ending the recording drops any reply still on its way.
  useEffect(() => {
    if (ptt.phase !== "recording" || !status?.partials || !client) return;
    const { since } = ptt;
    const stop = startPartials({
      snapshot: (seconds) => recorder.current.snapshot(seconds),
      send: async (audio, partial) =>
        client.call<VoiceTranscribeResult>("voice.transcribe", {
          audio: await readBase64(audio),
          mime: "audio/wav",
          partial,
        }),
      show: setProvisional,
      elapsedMs: () => Date.now() - since,
    });
    return () => {
      stop();
      setProvisional("");
    };
  }, [ptt, status?.partials, client]);

  // Switching session, leaving the panel or closing the window ends any recording.
  useEffect(() => {
    const current = recorder.current;
    const end = () => {
      current.discard();
      // `cancel` reads only refs and state setters, so any render's `dispatch` will do.
      dispatch({ type: "cancel" });
    };
    const unwatch = onWindowClose(window, end);
    return () => {
      unwatch();
      end();
    };
  }, [sessionId]);

  return { ptt, now, pttRef, dispatch, sentTo, consent, status, setLanguage, provisional, announced, notice, needs, dismissNeeds: () => setNeeds(null), client, dismissNotice: () => setNotice(null), mode: () => input.current.mode };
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
