// The personality voice journey: preview a personality's voice, then hear the next reply.

import type { ConfigEntry, PersonalitiesListResult, VoiceSpeakParams, VoiceVoicesResult } from "@imperium/protocol";

import { expect } from "../fixtures.ts";
import { messageBox, openApp, panel, type Journey } from "./journey.ts";

const entry = (key: string, value: unknown, label: string, kind = "string"): ConfigEntry => ({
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

/** J22. Preview the personality's voice, stop it with Esc, and have the next reply read aloud. */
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
        personalities: [{ id: "luxion", name: "Luxion", source: "builtin", overrides: false, has_voice: true }],
      }),
    );
    daemon.on("voice.voices", (): VoiceVoicesResult => ({ voices: [], kokoro_ready: false }));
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
