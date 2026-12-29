// Runs the desktop interface in Chromium and WebKit against a fake daemon (e2e/fake-daemon.ts).
// The page is the Vite build, served by `vite preview`.

import { existsSync } from "node:fs";
import { resolve } from "node:path";

import { defineConfig, devices } from "@playwright/test";

const PORT = 4173;
/** The desktop package: this file is in `e2e/`, and the build and `vite` are one folder up. */
const ROOT = resolve(import.meta.dirname, "..");
// CI's check-web.sh has built `dist` already; anywhere else it is built first, so a stale `dist` is never served.
const serve = `pnpm exec vite preview --host 127.0.0.1 --port ${PORT} --strictPort`;
const command = process.env.CI && existsSync(resolve(ROOT, "dist", "index.html")) ? serve : `pnpm exec vite build && ${serve}`;

export default defineConfig({
  testDir: ".",
  testMatch: "**/*.spec.ts",
  testIgnore: process.env.IMPERIUM_PHONE_TESTS === "true" ? [] : ["**/phone-pairing.spec.ts"],
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: 0,
  // Long enough for a failing `expect` (15 s) to report itself rather than the test timing out.
  timeout: 60_000,
  expect: { timeout: 15_000 },
  reporter: process.env.CI ? [["list"]] : "list",
  use: { baseURL: `http://127.0.0.1:${PORT}`, trace: "retain-on-failure" },
  outputDir: resolve(ROOT, "test-results"),
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
    { name: "webkit", use: { ...devices["Desktop Safari"] } },
  ],
  webServer: {
    command,
    cwd: ROOT,
    url: `http://127.0.0.1:${PORT}`,
    reuseExistingServer: !process.env.CI,
    timeout: 180_000,
  },
});
