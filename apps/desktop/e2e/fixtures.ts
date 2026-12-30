// The test fixtures: a fake daemon per test, the Tauri stand-in installed before the app runs,
// and fake terminals wired to the page. Import `test` and `expect` from here, not Playwright.

import { test as base, expect } from "@playwright/test";

import { FakeDaemon } from "./fake-daemon.ts";
import { FakeTerminals } from "./fake-terminals.ts";
import { installTauri } from "./tauri-stand-in.ts";
import { FIRST_USE_TIPS } from "../src/tour/tips.ts";

/**
 * The layout the app opens with: the session and the Preview panel side by side in one column, so
 * a narrow window does not fold the Preview away.
 */
const LAYOUT = {
  arrangement: [
    { id: "left", panels: ["project-list"] },
    { id: "main", panels: ["session", "preview"] },
  ],
  environment: "env-demo",
  session: "s1",
};

/**
 * Settings of a user who has seen the first-run tour and every first-use tip: the tour's backdrop and
 * a tip card would otherwise cover the page and intercept clicks.
 */
const SETTINGS = {
  version: 1,
  tour: { outcome: "skipped", at: "2026-01-01T00:00:00.000Z" },
  tipsSeen: FIRST_USE_TIPS.map((tip) => tip.id),
};

type Options = {
  /** Local documents that replace the seeded ones, by name (`settings`, `layout`, `cache`, `mods`). */
  store: Record<string, unknown>;
  /**
   * Whether the Tauri stand-in runs (the desktop app); `false` opens the page as a plain browser
   * preview, connected by the saved URL and token, with the documents in local storage.
   */
  tauri: boolean;
};

/** Runs in the page instead of the stand-in: a browser preview that remembers the daemon and the documents. */
function seedBrowser(options: { connection: { url: string; token: string }; store: Record<string, unknown> }): void {
  if (sessionStorage.getItem("__seeded")) return;
  sessionStorage.setItem("__seeded", "1");
  localStorage.setItem("imperium.devConnection", JSON.stringify(options.connection));
  for (const [name, document] of Object.entries(options.store)) localStorage.setItem(`imperium.store.${name}`, JSON.stringify(document));
}

/** The native commands a test answers itself, and those the app asked for. */
export class NativeCommands {
  /** Every command answered here, in order, with its arguments. */
  readonly calls: { command: string; args: Record<string, unknown> }[] = [];
  /** Requests sent on the app's user connection, separate from webview traffic. */
  readonly userCalls: { method: string; params: unknown }[] = [];
  private readonly handlers = new Map<string, (args: Record<string, unknown>) => unknown>();

  /** Registers (or replaces) the answer to a native command. */
  on(command: string, handler: (args: Record<string, unknown>) => unknown): this {
    this.handlers.set(command, handler);
    return this;
  }

  async handle(command: string, args: Record<string, unknown>): Promise<{ handled: boolean; value?: unknown }> {
    const handler = this.handlers.get(command);
    if (!handler) return { handled: false };
    this.calls.push({ command, args });
    return { handled: true, value: await handler(args) };
  }
}

type Fixtures = { daemon: FakeDaemon; terminals: FakeTerminals; native: NativeCommands; app: void };

export const test = base.extend<Fixtures & Options>({
  store: [{}, { option: true }],
  tauri: [true, { option: true }],
  // eslint-disable-next-line no-empty-pattern
  daemon: async ({}, use) => {
    const daemon = new FakeDaemon();
    await daemon.start();
    await use(daemon);
    await daemon.stop();
  },
  terminals: async ({ page }, use) => {
    const terminals = new FakeTerminals((channel, message) =>
      page.evaluate(([c, m]) => (window as unknown as { __deliver: (c: string, m: unknown) => void }).__deliver(c as string, m), [channel, message]),
    );
    await page.exposeFunction("__fakeTerminal", (command: string, args: Record<string, unknown>) => terminals.handle(command, args));
    await use(terminals);
  },
  native: async ({ page }, use) => {
    const native = new NativeCommands();
    await page.exposeFunction("__fakeNative", (command: string, args: Record<string, unknown>) => native.handle(command, args));
    await use(native);
  },
  // Installs the stand-in; tests that need a daemon or terminals list those fixtures as well.
  app: [
    async ({ page, daemon, terminals, native, store, tauri }, use) => {
      void terminals;
      void native;
      if (!tauri) {
        await page.addInitScript(seedBrowser, { connection: daemon.connection(), store: { layout: LAYOUT, settings: SETTINGS, ...store } });
        await use();
        return;
      }
      // `runtime_user_call` (the app's own connection) goes to the same fake daemon; an error
      // answer is thrown with the text the native command rejects with (imperium-client's
      // `imperium-core returned error <code>: <message>`), so the code reaches the app as it does there.
      await page.exposeFunction("__fakeUserCall", async (method: string, params: unknown) => {
        native.userCalls.push({ method, params });
        const answer = await daemon.dispatch(method, params);
        if ("error" in answer) throw new Error(`imperium-core returned error ${answer.error.code}: ${answer.error.message}`);
        return answer.result;
      });
      await page.addInitScript(installTauri, { connection: daemon.connection(), store: { layout: LAYOUT, settings: SETTINGS, ...store } });
      await use();
    },
    { auto: true },
  ],
});

export { expect, LAYOUT, SETTINGS };
