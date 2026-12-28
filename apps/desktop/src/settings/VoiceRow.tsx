// `voice.speak.voice`: the voice picker with its licence, and Preview.

import { useEffect, useState, useSyncExternalStore } from "react";
import type { ConfigEntry, VoiceVoicesResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Select } from "../components/Select";
import { Row } from "../components/SettingsRow";
import { player } from "../sessions/player";
import { PREVIEW_KEY, PREVIEW_SENTENCE, voicePicker } from "../sessions/voiceOptions";
import { ConfigRow } from "./ConfigRow";
import { SpeakingAnnouncer } from "../components/SpeakingAnnouncer";
import { SpeechConsentCard } from "../panels/SpeechConsentCard";

const systemVoices = (): string[] => (typeof speechSynthesis === "undefined" ? [] : speechSynthesis.getVoices().map((voice) => voice.name));

export function VoiceRow({
  entry,
  engine,
  client,
  onSet,
}: {
  entry: ConfigEntry;
  /** The value of `voice.speak.engine`. */
  engine: string;
  client: DaemonClient;
  onSet: (key: string, value: unknown) => void;
}) {
  const [daemon, setDaemon] = useState<VoiceVoicesResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setError(null);
    client
      .call<VoiceVoicesResult>("voice.voices", {})
      .then(setDaemon)
      .catch((reason: unknown) => setError(String(reason instanceof Error ? reason.message : reason)));
  }, [client]);
  // The system lists its voices a moment after the first ask, and says so with an event.
  const [system, setSystem] = useState(systemVoices);
  useEffect(() => {
    if (typeof speechSynthesis === "undefined") return;
    const read = () => setSystem(systemVoices());
    read();
    speechSynthesis.addEventListener("voiceschanged", read);
    return () => speechSynthesis.removeEventListener("voiceschanged", read);
  }, []);

  const state = useSyncExternalStore(player.subscribe, player.state);
  const playing = state.playing?.key === PREVIEW_KEY;
  // Leaving Settings ends the preview.
  useEffect(
    () => () => {
      if (player.state().playing?.key === PREVIEW_KEY) player.stop();
    },
    [],
  );

  const value = typeof entry.value === "string" ? entry.value : "";
  const { options, attribution } = voicePicker(engine, value, daemon, system);
  const failed = state.failed?.key === PREVIEW_KEY ? state.failed.message : null;
  const badge =
    entry.source === "user" ? (
      <button className="ghost reset-link" onClick={() => onSet(entry.key, null)} aria-label={`Reset ${entry.label} to its default`}>
        Reset
      </button>
    ) : null;
  const preview = (
    <button type="button" onClick={() => (playing ? player.stop() : void player.play({ key: PREVIEW_KEY, texts: [PREVIEW_SENTENCE] }))}>
      {playing ? "Stop preview" : "Preview"}
    </button>
  );
  const notes = [
    attribution && <span key="attribution">{attribution} </span>,
    error && <span key="error" role="alert">Could not list voices: {error} </span>,
    failed && <span key="failed" role="alert">{failed}</span>,
    <SpeakingAnnouncer key="speaking" only={PREVIEW_KEY} />,
    <SpeechConsentCard key="consent" readingKey={PREVIEW_KEY} />,
  ];

  // An engine that lists no voices keeps the plain text field, with Preview under it.
  if (!options) {
    return (
      <>
        <ConfigRow entry={entry} disabled={false} onSet={onSet} />
        <Row label="Voice preview" description={notes} sub>
          {preview}
        </Row>
      </>
    );
  }
  return (
    <Row
      label={entry.label}
      description={
        <>
          {entry.description} ({entry.key}) {notes}
        </>
      }
      badge={badge}
    >
      <Select value={value} options={options} onChange={(next) => onSet(entry.key, next)} disabled={!daemon && !error} placeholder={daemon || error ? "—" : "Loading…"} aria-label={entry.label} />
      {preview}
    </Row>
  );
}
