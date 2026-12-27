// The voice journeys: a personality's voice, dictation, consent, and reading replies aloud.

import type {
  ConfigEntry,
  PersonalitiesListResult,
  VoiceSpeakParams,
  VoiceStatusResult,
  VoiceTargetResult,
  VoiceTranscribeResult,
  VoiceVoicesResult,
} from "@imperium/protocol";

import { RpcFailure, type FakeDaemon } from "../fake-daemon.ts";
import { expect } from "../fixtures.ts";
import { heard, refuseMicrophone, standInAudio } from "../voice-standin.ts";
import { choose, messageBox, openApp, panel, type Journey } from "./journey.ts";

const entry = (key: string, value: unknown, label: string, kind: ConfigEntry["kind"] = "string"): ConfigEntry => ({
  key,
  section: key.split(".")[0],
  label,
  description: `${label}.`,
  kind,
  options: [],
  default: value,
  value,
  source: "default",
  restart: false,
});

/** J22. Switch personality, preview its voice, stop it with Esc, and have the next reply read aloud. */
export const J22: Journey = {
  id: "J22",
  title: "preview a personality voice and hear the next reply",
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    daemon.config = [
      entry("policy.personality", "luxion", "Personality"),
      entry("voice.speak.personality_voice", "auto", "Personality voice"),
      entry("voice.speak.auto_read", true, "Read replies aloud", "bool"),
    ];
    daemon.on(
      "personalities.list",
      (): PersonalitiesListResult => ({
        default: "marcus_aurelius",
        personalities: [
          { id: "luxion", name: "Luxion", source: "builtin", overrides: false, has_voice: true },
          { id: "yoda", name: "Yoda", source: "builtin", overrides: false, has_voice: true },
        ],
      }),
    );
    daemon.on("voice.voices", (): VoiceVoicesResult => ({ voices: [], kokoro_ready: false }));
    daemon.on("config.set", (params) => {
      const { key, value } = params as { key: string; value: unknown };
      daemon.config = daemon.config.map((row) => (row.key === key ? { ...row, value, source: "user" as const } : row));
      return { entry: daemon.config.find((row) => row.key === key), restart: false, overridden: false };
    });
    let spoken = 0;
    daemon.on("voice.speak", () => ({ speak_id: `speak-${(spoken += 1)}`, engine: "kokoro" }));
    daemon.on("voice.stop", () => ({}));
    await openApp(page);

    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("dialog", { name: "Settings" });
    await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Personality" }).click();
    await expect(settings.getByText("Its own voice profile")).toBeVisible();
    await settings.getByRole("button", { name: "Preview the personality voice" }).press("Enter");
    await expect.poll(() => daemon.called<VoiceSpeakParams>("voice.speak").map((call) => call.personality)).toEqual(["luxion"]);
    await page.keyboard.press("Escape");
    await expect.poll(() => daemon.called("voice.stop")).toHaveLength(1);
    await expect(settings).toBeVisible();
    // Another personality brings its own voice: the request names it.
    await choose(page, settings, "Personality", /Yoda/);
    await expect(settings.getByRole("combobox", { name: "Personality", exact: true })).toContainText("Yoda");
    await settings.getByRole("button", { name: "Preview the personality voice" }).press("Enter");
    await expect.poll(() => daemon.called<VoiceSpeakParams>("voice.speak").at(-1)?.personality).toBe("yoda");
    await page.keyboard.press("Escape");
    await expect.poll(() => daemon.called("voice.stop")).toHaveLength(2);
    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);

    await messageBox(page).fill("Say hello");
    await panel(page, "Session").getByRole("button", { name: "Send" }).click();
    await expect(panel(page, "Session").getByRole("button", { name: "Stop" })).toBeVisible();
    live.say("Hello from Luxion.");
    live.end();
    // The daemon picks the active personality's profile: the request names none.
    await expect.poll(() => daemon.called<VoiceSpeakParams>("voice.speak").at(-1)?.text).toBe("Hello from Luxion.");
    expect(daemon.called<VoiceSpeakParams>("voice.speak").at(-1)?.personality).toBeUndefined();
  },
};

/** Longer than the shortest recording that is kept. */
const SPEAKING_MS = 400;

/** The daemon side of dictation on this computer. */
function localDictation(daemon: FakeDaemon): void {
  daemon.on("voice.status", (): VoiceStatusResult => ({ language: "auto", english_only: false, model: "ggml-base.bin", partials: false }));
  daemon.on("voice.target", (): VoiceTargetResult => ({ target: "local", consented: true }));
}

/** J23. Dictate by holding the key and by toggling, cancel, consent to a hosted engine, be refused the microphone. */
export const J23: Journey = {
  id: "J23",
  title: "dictate, cancel, consent to a hosted engine and see a refused microphone",
  async run({ page, daemon }) {
    daemon.live("s1");
    daemon.config = [entry("voice.input.mode", "push", "Dictation mode")];
    localDictation(daemon);
    const texts = ["first words", "second words", "third words"];
    let hosted = false;
    let consented = false;
    daemon.on("voice.transcribe", (): VoiceTranscribeResult => {
      if (hosted && !consented) throw new RpcFailure(-32015, "consent is needed to send audio to speech.example");
      return { text: texts.shift() ?? "" };
    });
    daemon.on("voice.consent_grant", () => {
      consented = true;
      return {};
    });
    await standInAudio(page);
    await openApp(page);
    const session = panel(page, "Session");
    const box = messageBox(page);
    const talk = session.getByRole("button", { name: "Talk" });
    const recording = session.getByRole("button", { name: "Recording: press to transcribe" });
    const chord = async () => {
      await page.keyboard.down("Control");
      await page.keyboard.down("Space");
    };
    const release = async () => {
      await page.keyboard.up("Space");
      await page.keyboard.up("Control");
    };

    // Push to talk: hold the key, let go.
    await box.focus();
    await chord();
    await expect(recording).toBeVisible();
    await page.waitForTimeout(SPEAKING_MS);
    await release();
    await expect(box).toHaveValue("first words");

    // Toggle: the setting is read again when the window is focused.
    daemon.config = [entry("voice.input.mode", "toggle", "Dictation mode")];
    const reads = daemon.called("config.describe").length;
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expect.poll(() => daemon.called("config.describe").length).toBeGreaterThan(reads);
    await chord();
    await release();
    await expect(recording).toBeVisible();
    await page.waitForTimeout(SPEAKING_MS);
    await chord();
    await release();
    await expect(box).toHaveValue("first words second words");

    // A cancelled recording sends nothing.
    await talk.press("Enter");
    await expect(recording).toBeVisible();
    await page.waitForTimeout(SPEAKING_MS);
    await page.keyboard.press("Escape");
    await expect(talk).toHaveAttribute("aria-pressed", "false");
    expect(daemon.called("voice.transcribe")).toHaveLength(2);

    // A hosted engine: refused until the user agrees, and cancelling the card sends nothing more.
    hosted = true;
    daemon.on("voice.target", (): VoiceTargetResult => ({ target: "hosted", endpoint: "speech", host: "speech.example", consented: false }));
    const dictate = async () => {
      await talk.press("Enter");
      await expect(recording).toBeVisible();
      await page.waitForTimeout(SPEAKING_MS);
      await recording.press("Enter");
    };
    const card = session.getByRole("alertdialog", { name: "Send speech to a hosted service" });
    await dictate();
    await expect(card).toContainText("speech.example");
    await card.getByRole("button", { name: "Cancel" }).click();
    await expect(card).toHaveCount(0);
    await expect(box).toHaveValue("first words second words");
    expect(daemon.called("voice.consent_grant")).toEqual([]);
    await dictate();
    await card.getByRole("button", { name: "Allow once" }).click();
    await expect(box).toHaveValue("first words second words third words");
    expect(daemon.called("voice.consent_grant")).toMatchObject([
      { endpoint: "speech", origin: "speech.example", kind: "audio", mode: "once" },
    ]);

    // A refused microphone says so, and nothing is sent.
    const sent = daemon.called("voice.transcribe").length;
    await refuseMicrophone(page);
    await talk.press("Enter");
    await expect(session.getByText(/Microphone access was refused/)).toBeVisible();
    expect(daemon.called("voice.transcribe")).toHaveLength(sent);
  },
};

/** J24. Read one reply aloud and stop it; let a reply be read by itself and interrupt it by recording. */
export const J24: Journey = {
  id: "J24",
  title: "read a reply aloud, stop it, and interrupt auto-read by recording",
  async run({ page, daemon }) {
    const live = daemon.live("s1");
    daemon.config = [entry("voice.speak.auto_read", false, "Read replies aloud", "bool")];
    localDictation(daemon);
    let jobs = 0;
    daemon.on("voice.speak", () => {
      const speakId = `speak-${(jobs += 1)}`;
      daemon.notify("voice.audio", { speak_id: speakId, seq: 0, audio: "AAAA", mime: "audio/wav", done: true });
      return { speak_id: speakId, engine: "kokoro" };
    });
    daemon.on("voice.stop", () => ({}));
    await standInAudio(page);
    await openApp(page);
    const session = panel(page, "Session");
    const box = messageBox(page);
    const reply = async (question: string, answer: string) => {
      await box.fill(question);
      await session.getByRole("button", { name: "Send" }).click();
      await expect(session.getByRole("button", { name: "Stop", exact: true })).toBeVisible();
      live.say(answer);
      live.end();
    };

    await reply("Say hello", "Hello there.");
    const read = session.getByRole("button", { name: "Read this reply aloud" }).last();
    await read.click();
    await expect.poll(() => heard(page).then((seen) => seen.played)).toBe(1);
    expect(daemon.called<VoiceSpeakParams>("voice.speak").map((call) => call.text)).toEqual(["Hello there."]);
    await session.getByRole("button", { name: "Stop reading this reply" }).click();
    await expect.poll(() => daemon.called("voice.stop")).toEqual([{ speak_id: "speak-1" }]);
    expect((await heard(page)).stopped).toBe(1);

    daemon.config = [entry("voice.speak.auto_read", true, "Read replies aloud", "bool")];
    await reply("Say more", "And more.");
    await expect.poll(() => heard(page).then((seen) => seen.played)).toBe(2);
    await session.getByRole("button", { name: "Talk" }).press("Enter");
    await expect.poll(() => daemon.called("voice.stop")).toEqual([{ speak_id: "speak-1" }, { speak_id: "speak-2" }]);
    expect((await heard(page)).stopped).toBe(2);
    await page.keyboard.press("Escape");
    expect(daemon.called("voice.transcribe")).toEqual([]);
  },
};
