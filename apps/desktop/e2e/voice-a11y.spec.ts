// The accessibility pass of the voice surfaces (VOICE/A11Y): the composer's voice controls and
// consent card, reading replies aloud, and the Voice and personality settings. Axe on each, what
// the live regions say (a spy on every one of them), focus order, the keys that stop, reduced
// motion and forced colours.

import type { ConfigEntry, PersonalitiesListResult, VoiceVoicesResult } from "@imperium/protocol";
import type { Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import { RpcFailure, type FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

const PROVISIONAL = "provisional words only";
const FINAL = "the final transcript";

/** A microphone that delivers samples, and a spy that records what any live region gains. */
async function standIns(page: Page): Promise<void> {
  await page.addInitScript(() => {
    class Context {
      sampleRate = 16_000;
      destination = {};
      audioWorklet = { addModule: async () => {} };
      createMediaStreamSource = () => ({ connect() {}, disconnect() {} });
      // Reading aloud resumes the audio output from the click.
      resume = async () => {};
      close = async () => {};
    }
    class Worklet {
      port: { onmessage: ((event: { data: Float32Array }) => void) | null } = { onmessage: null };
      private timer = setInterval(() => this.port.onmessage?.({ data: new Float32Array(1600) }), 100);
      connect(): void {}
      disconnect(): void {
        clearInterval(this.timer);
      }
    }
    Object.defineProperty(window, "AudioContext", { value: Context, configurable: true });
    Object.defineProperty(window, "AudioWorkletNode", { value: Worklet, configurable: true });
    Object.defineProperty(navigator, "mediaDevices", {
      value: { getUserMedia: async () => ({ getTracks: () => [] }) },
      configurable: true,
    });

    const said: string[] = [];
    Object.defineProperty(window, "__said", { value: said });
    const LIVE = '[role="status"], [role="alert"], [aria-live]:not([aria-live="off"])';
    const spoken = (node: Node): string => {
      if (node instanceof Element) {
        if (node.closest('[aria-hidden="true"]')) return "";
        const copy = node.cloneNode(true) as Element;
        copy.querySelectorAll('[aria-hidden="true"]').forEach((part) => part.remove());
        return copy.textContent ?? "";
      }
      return node.parentElement?.closest('[aria-hidden="true"]') ? "" : (node.textContent ?? "");
    };
    new MutationObserver((records) => {
      for (const record of records) {
        const target = record.target instanceof Element ? record.target : record.target.parentElement;
        const inside = target?.closest(LIVE);
        const changed = record.type === "characterData" ? [record.target] : [...record.addedNodes];
        for (const node of changed) {
          const regions = inside
            ? [node]
            : node instanceof Element
              ? [...(node.matches(LIVE) ? [node] : []), ...node.querySelectorAll(LIVE)]
              : [];
          for (const region of regions) {
            const text = spoken(region).trim();
            if (text) said.push(text);
          }
        }
      }
    }).observe(document, { subtree: true, childList: true, characterData: true });
  });
}

const said = (page: Page): Promise<string[]> => page.evaluate(() => (window as unknown as { __said: string[] }).__said.slice());
const times = async (page: Page, words: string) => (await said(page)).filter((text) => text.includes(words)).length;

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

function voiceDaemon(daemon: FakeDaemon): void {
  daemon.config = [
    entry("policy.personality", "luxion", "Personality"),
    entry("voice.speak.personality_voice", "auto", "Personality voice"),
    entry("voice.speak.voice", "", "Voice"),
    entry("voice.speak.engine", "kokoro", "Speech engine"),
  ];
  daemon.on("voice.status", () => ({ language: "auto", partials: true, english_only: false, model: "ggml-base.bin" }));
  daemon.on("voice.transcribe", (params) => {
    const { partial } = params as { partial?: number };
    return partial === undefined ? { text: FINAL } : { text: PROVISIONAL, partial };
  });
  daemon.on("voice.voices", (): VoiceVoicesResult => ({ voices: [], kokoro_ready: false }));
  daemon.on("voice.consent_list", () => ({ consents: [] }));
  let spoken = 0;
  daemon.on("voice.speak", () => ({ speak_id: `speak-${(spoken += 1)}`, engine: "kokoro" }));
  daemon.on("voice.stop", () => ({}));
  daemon.on(
    "personalities.list",
    (): PersonalitiesListResult => ({
      default: "luxion",
      personalities: [{ id: "luxion", name: "Luxion", source: "builtin", overrides: false, has_voice: true }],
    }),
  );
}

test("dictation: provisional text is silent, the final text is said once, and the controls pass axe", async ({ page, daemon }) => {
  voiceDaemon(daemon);
  await standIns(page);
  await openApp(page);
  const session = panel(page, "Session");
  const box = messageBox(page);

  // Focus order: the message, then the dictation language, then the microphone.
  await box.focus();
  await page.keyboard.press("Tab");
  await expect(session.getByRole("combobox", { name: "Dictation language" })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(session.getByRole("button", { name: "Talk" })).toBeFocused();

  await page.keyboard.press("Enter");
  const talking = session.getByRole("button", { name: "Recording: press to transcribe" });
  await expect(talking).toHaveAttribute("aria-pressed", "true");
  await expect(session.getByText(PROVISIONAL)).toBeVisible();
  await expectAccessible(page, "voice recording");
  await talking.press("Enter");
  await expect(box).toHaveValue(FINAL);
  await expect.poll(() => times(page, FINAL)).toBe(1);
  expect(await times(page, PROVISIONAL), "provisional text is never announced").toBe(0);
});

test("Esc cancels a recording; the pulsing dot is still with reduced motion and the state is written out", async ({ page, daemon }) => {
  voiceDaemon(daemon);
  await standIns(page);
  await page.emulateMedia({ reducedMotion: "reduce", forcedColors: "active" });
  await openApp(page);
  const session = panel(page, "Session");

  await session.getByRole("button", { name: "Talk" }).press("Enter");
  await expect(session.getByRole("status").filter({ hasText: "Recording" })).toContainText("Esc to cancel");
  expect(await page.locator(".ptt-dot").evaluate((dot) => getComputedStyle(dot).animationName)).toBe("none");
  await page.keyboard.press("Escape");
  await expect(session.getByRole("button", { name: "Talk" })).toBeVisible();
  expect(daemon.called("voice.transcribe")).toHaveLength(0);
});

test("the consent card takes focus on the answer that sends nothing, and Esc gives that answer", async ({ page, daemon }) => {
  voiceDaemon(daemon);
  daemon.on("voice.transcribe", () => {
    throw new RpcFailure(-32015, "consent required");
  });
  daemon.on("voice.target", () => ({ target: "hosted", host: "speech.example", endpoint: "transcription" }));
  await standIns(page);
  await openApp(page);
  const session = panel(page, "Session");

  await session.getByRole("button", { name: "Talk" }).press("Enter");
  await page.waitForTimeout(700);
  await session.getByRole("button", { name: "Recording: press to transcribe" }).press("Enter");
  const card = page.getByRole("alertdialog", { name: "Send speech to a hosted service" });
  await expect(card.getByRole("button", { name: "Cancel" })).toBeFocused();
  await expectAccessible(page, "voice consent");
  await page.keyboard.press("Escape");
  await expect(card).toHaveCount(0);
  await expect(messageBox(page)).toBeFocused();
  expect(daemon.called("voice.consent_grant")).toHaveLength(0);
});

test("reading a reply is announced once per start and Esc stops it", async ({ page, daemon }) => {
  voiceDaemon(daemon);
  await standIns(page);
  const live = daemon.live("s1");
  await openApp(page);
  const session = panel(page, "Session");
  live.begin("Say hello");
  live.say("Hello there.");
  live.end();

  for (let start = 1; start <= 2; start += 1) {
    await session.getByRole("button", { name: "Read this reply aloud" }).press("Enter");
    await expect(session.getByRole("button", { name: "Stop reading this reply" })).toBeVisible();
    await expect.poll(() => times(page, "Reading aloud")).toBe(start);
    await expectAccessible(page, "reading aloud");
    await page.keyboard.press("Escape");
    await expect(session.getByRole("button", { name: "Read this reply aloud" })).toBeVisible();
    await expect.poll(() => daemon.called("voice.stop").length).toBe(start);
    expect(await times(page, "Reading aloud")).toBe(start);
  }
});

test("the Voice and personality settings pass axe, and a preview is announced once inside the dialog", async ({ page, daemon }) => {
  voiceDaemon(daemon);
  // The preview waits for the personalities: hold the list so that state is seen, not raced.
  let answer = (_list: PersonalitiesListResult): void => {};
  const list = new Promise<PersonalitiesListResult>((resolve) => (answer = resolve));
  daemon.on("personalities.list", () => list);
  await standIns(page);
  await openApp(page);
  await page.keyboard.press("ControlOrMeta+,");
  const settings = page.getByRole("dialog", { name: "Settings" });
  const sections = settings.getByRole("navigation", { name: "Settings sections" });

  await sections.getByRole("button", { name: "Media and voice" }).click();
  await expect(settings.getByRole("region", { name: "Speech sent to hosted services" })).toBeVisible();
  await expectAccessible(page, "voice settings");

  await sections.getByRole("button", { name: "Personality" }).click();
  const preview = settings.getByRole("button", { name: "Preview the personality voice" });
  await expect(preview).toBeDisabled();
  answer({ default: "luxion", personalities: [{ id: "luxion", name: "Luxion", source: "builtin", overrides: false, has_voice: true }] });
  // press() does not wait for a disabled button, and a press on one is lost.
  await expect(preview).toBeEnabled();
  await preview.press("Enter");
  await expect(settings.getByRole("button", { name: "Stop preview of the personality voice", exact: true })).toHaveText("Stop preview");
  await expect.poll(() => times(page, "Reading aloud")).toBe(1);
  await expectAccessible(page, "personality voice");
});
