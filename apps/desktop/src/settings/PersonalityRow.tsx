// The row that picks the root agent's personality, and the row for the voice it reads aloud with.

import { useEffect, useState, useSyncExternalStore } from "react";
import type { ConfigEntry, PersonalitiesListResult, VoiceVoicesResult } from "@imperium/protocol";
import { Select } from "../components/Select";
import { Row } from "../components/SettingsRow";
import type { DaemonClient } from "@imperium/client";
import { player } from "../sessions/player";
import { SpeakingAnnouncer } from "../components/SpeakingAnnouncer";
import { PERSONALITY_PREVIEW, PREVIEW_SENTENCE, voicePicker } from "../sessions/voiceOptions";
import { SpeechConsentCard } from "../panels/SpeechConsentCard";

/** The player's key for this row's preview. */

/** The value of `policy.personality` that turns personalities off. */
const NO_PERSONALITY = "none";

/**
 * `policy.personality` as a select of the personalities the daemon finds (local ones, which win,
 * then the workflow packs' and the built-in ones), the default marked, plus None. A value the
 * daemon does not find stays listed, marked as falling back to the default.
 */
export function PersonalityRow({
  entry,
  voice,
  engine,
  client,
  onSet,
}: {
  entry: ConfigEntry;
  /** The `voice.speak.personality_voice` entry, when the daemon has it. */
  voice?: ConfigEntry;
  /** The value of `voice.speak.engine`. */
  engine: string;
  client: DaemonClient;
  onSet: (key: string, value: unknown) => void;
}) {
  const [list, setList] = useState<PersonalitiesListResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    client
      .call<PersonalitiesListResult>("personalities.list", {})
      .then(setList)
      .catch((reason: unknown) => setError(String(reason instanceof Error ? reason.message : reason)));
  }, [client]);

  const fallback = list?.default ?? String(entry.default ?? "");
  const raw = typeof entry.value === "string" ? entry.value.trim() : "";
  const value = raw === "" || raw.toLowerCase() === NO_PERSONALITY ? NO_PERSONALITY : raw;
  const options = [
    ...(list?.personalities ?? []).map((personality) => ({
      value: personality.id,
      label: personality.name,
      description: [
        personality.id === fallback ? "Default" : null,
        personality.source === "local" ? (personality.overrides ? "Local, overrides the pack's" : "Local") : null,
      ]
        .filter(Boolean)
        .join(" · ") || undefined,
    })),
    { value: NO_PERSONALITY, label: "None", description: "Plain replies with no personality" },
  ];
  if (list && !options.some((option) => option.value === value)) {
    options.unshift({ value, label: value, description: `Not found: ${fallback} is used` });
  }
  const badge =
    entry.source === "user" ? (
      <>
        <span className="settings-default">Default: {fallback}</span>
        <button className="ghost reset-link" onClick={() => onSet(entry.key, null)} aria-label={`Reset ${entry.label} to its default`}>
          Reset
        </button>
      </>
    ) : null;
  const description = `${entry.description} (${entry.key})${error ? ` Could not list personalities: ${error}` : ""}`;
  const selected = list?.personalities.find((personality) => personality.id === value);
  return (
    <>
      <Row label={entry.label} description={description} badge={badge} tooltip={entry.source === "default" ? `Default: ${fallback}` : undefined}>
        <Select
          value={value}
          options={options}
          onChange={(next) => onSet(entry.key, next)}
          disabled={!list}
          placeholder={list ? "—" : "Loading…"}
          aria-label={entry.label}
        />
      </Row>
      {voice && <PersonalityVoiceRow entry={voice} engine={engine} personality={selected?.id ?? null} hasVoice={selected?.has_voice === true} client={client} onSet={onSet} />}
    </>
  );
}

const systemVoices = (): string[] => (typeof speechSynthesis === "undefined" ? [] : speechSynthesis.getVoices().map((voice) => voice.name));

/** The selected personality's voice: a preview, a voice that replaces it, and an Off switch. */
function PersonalityVoiceRow({
  entry,
  engine,
  personality,
  hasVoice,
  client,
  onSet,
}: {
  entry: ConfigEntry;
  engine: string;
  personality: string | null;
  hasVoice: boolean;
  client: DaemonClient;
  onSet: (key: string, value: unknown) => void;
}) {
  const [daemon, setDaemon] = useState<VoiceVoicesResult | null>(null);
  useEffect(() => {
    client
      .call<VoiceVoicesResult>("voice.voices", {})
      .then(setDaemon)
      // The voice row beside this one reports a list that cannot be read.
      .catch(() => undefined);
  }, [client]);
  const state = useSyncExternalStore(player.subscribe, player.state);
  const playing = state.playing?.key === PERSONALITY_PREVIEW;
  const failed = state.failed?.key === PERSONALITY_PREVIEW ? state.failed.message : null;
  // Esc ends the preview and nothing else; so does leaving Settings.
  useEffect(() => {
    if (!playing) return;
    const stop = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      player.stop();
    };
    window.addEventListener("keydown", stop, true);
    return () => window.removeEventListener("keydown", stop, true);
  }, [playing]);
  useEffect(
    () => () => {
      if (player.state().playing?.key === PERSONALITY_PREVIEW) player.stop();
    },
    [],
  );

  const raw = typeof entry.value === "string" ? entry.value.trim() : "";
  const off = raw === "off";
  const chosen = off || raw === "" ? "auto" : raw;
  const offered = voicePicker(engine, chosen === "auto" ? "" : chosen, daemon, systemVoices()).options ?? [];
  const options = [
    { value: "auto", label: "Automatic", description: "The personality's own profile" },
    ...offered.filter((option) => option.value !== "" && option.value !== "auto"),
  ];
  if (!options.some((option) => option.value === chosen)) options.push({ value: chosen, label: chosen, description: "Chosen voice" });
  const shown = off ? "Off" : chosen !== "auto" ? `Voice: ${chosen}` : hasVoice ? "Its own voice profile" : "No voice profile";
  return (
    <Row
      label={entry.label}
      description={
        <>
          {shown} ({entry.key}) {!personality && <span>Choose a personality to preview its voice. </span>}
          {failed && <span role="alert">{failed}</span>}
          <SpeakingAnnouncer only={PERSONALITY_PREVIEW} />
          <SpeechConsentCard readingKey={PERSONALITY_PREVIEW} />
        </>
      }
      sub
    >
      <Select value={chosen} options={options} onChange={(next) => onSet(entry.key, next === "auto" ? null : next)} disabled={off} aria-label="Personality voice override" />
      <button
        type="button"
        disabled={!personality}
        // The name keeps the visible words (WCAG 2.5.3), so it follows the state with them.
        aria-label={playing ? "Stop preview of the personality voice" : "Preview the personality voice"}
        onClick={() => (playing ? player.stop() : void player.play({ key: PERSONALITY_PREVIEW, texts: [PREVIEW_SENTENCE], personality: personality ?? undefined }))}
      >
        {playing ? "Stop preview" : "Preview"}
      </button>
      <label>
        <input type="checkbox" checked={off} onChange={(event) => onSet(entry.key, event.target.checked ? "off" : null)} /> Personality voice off
      </label>
    </Row>
  );
}
