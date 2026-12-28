// The runtime sections of Settings: a section per installed runtime, its status card and then its
// settings under Loading, Memory and Advanced; it appears after an install and goes after a removal
// unless the user has set one of its keys.

import type { Locator, Page } from "@playwright/test";

import type { ConfigEntry, RuntimeStatusResult, RuntimeVllmResult } from "@imperium/protocol";

import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

const entry = (key: string, label: string, source: ConfigEntry["source"] = "default"): ConfigEntry => ({
  key,
  section: key.split(".")[0],
  label,
  description: `What ${label.toLowerCase()} does.`,
  kind: "string",
  options: [],
  default: "",
  value: source === "default" ? "" : "set",
  source,
  restart: false,
});

const ENTRIES = [
  entry("models.local.tuned_profiles", "Use tuned profiles"),
  entry("runtime.llamacpp.context", "Max context per agent"),
  entry("runtime.llamacpp.backend", "llama.cpp backend"),
  entry("runtime.llamacpp.extra_args", "Extra llama-server arguments"),
  entry("runtime.vllm.extra_args", "Extra vLLM arguments"),
];

/** llama.cpp installed; vLLM as `vllm()` says. */
function fakeRuntimes(daemon: FakeDaemon, vllm: () => boolean): void {
  daemon.on(
    "runtime.status",
    (): RuntimeStatusResult => ({
      source: "pack",
      pack: "cpu",
      suggested_pack: "cpu",
      server_path: "/runtime/llama-server",
      installed: true,
      runs: true,
      version: "b1",
      devices: [],
      gpu_visible: null,
      problem: null,
      summary: "llama-server runs",
      llama_cpp_ref: "b1",
      candidates: [],
      install: null,
      backend: "cpu",
      auto_install: false,
      build: null,
      pinned_build: null,
      install_kind: "other",
      update: null,
      update_job: null,
      update_check: null,
      offers: [],
    }),
  );
  daemon.on(
    "runtime.vllm_status",
    (): RuntimeVllmResult => ({
      managed: vllm() ? { mode: "venv", version: "1.2.3", present: true } : null,
      launch: "vllm",
      modes: [{ mode: "venv", allowed: true }],
      restart_needed: false,
    }),
  );
}

async function openSettings(page: Page): Promise<Locator> {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  return page.getByRole("dialog", { name: "Settings" });
}

const pane = (settings: Locator, name: string) => settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name, exact: true });

test("an installed runtime has a section with its card first; the others are offered in Models", async ({ page, daemon }) => {
  daemon.config = ENTRIES;
  fakeRuntimes(daemon, () => false);
  const settings = await openSettings(page);
  await expect(pane(settings, "llama.cpp")).toBeVisible();
  await expect(pane(settings, "vLLM")).toHaveCount(0);
  await expect(pane(settings, "Princeps")).toHaveCount(0);

  await pane(settings, "Models").click();
  const absent = settings.getByRole("region", { name: "Not installed" });
  await expect(absent.getByRole("button", { name: "Set up (open vLLM settings)" })).toBeVisible();
  await expect(absent.getByRole("button", { name: "Set up (open Princeps settings)" })).toBeVisible();
  await expect(settings.getByText("Use tuned profiles", { exact: true })).toHaveCount(0);

  await pane(settings, "llama.cpp").click();
  await expect(settings.getByRole("heading", { level: 3 })).toHaveText(["llama.cpp runtime", "Loading", "Memory", "Advanced"]);
  await expect(settings.getByRole("region", { name: "Loading" }).getByText("Use tuned profiles", { exact: true })).toBeVisible();
});

test("a section appears after an install and goes after a removal unless a key of it is set", async ({ page, daemon }) => {
  let vllm = false;
  daemon.config = ENTRIES;
  fakeRuntimes(daemon, () => vllm);
  const settings = await openSettings(page);
  await expect(pane(settings, "llama.cpp")).toBeVisible();
  await expect(pane(settings, "vLLM")).toHaveCount(0);

  const progress = () => daemon.notify("runtime.vllm_progress", { state: "done", step: "done", mode: "venv" });
  vllm = true;
  progress();
  await expect(pane(settings, "vLLM")).toBeVisible();
  vllm = false;
  progress();
  await expect(pane(settings, "vLLM")).toHaveCount(0);
});

test("a section with a key the user set stays and says the runtime is not installed", async ({ page, daemon }) => {
  daemon.config = [entry("runtime.vllm.extra_args", "Extra vLLM arguments", "user")];
  fakeRuntimes(daemon, () => false);
  const settings = await openSettings(page);
  await pane(settings, "vLLM").click();
  await expect(settings.getByText("vLLM is not installed.")).toBeVisible();
  await expect(settings.getByRole("textbox", { name: "Extra vLLM arguments" })).toHaveValue("set");
});
