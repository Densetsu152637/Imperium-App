import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

// The signed APK needs keys this repository does not hold, so these check the wiring as text.

const read = (path: string) =>
  readFileSync(new URL(`../../../${path}`, import.meta.url), "utf8").replace(/\r\n/g, "\n");
const release = read(".github/workflows/release.yml");
const phone = read(".github/workflows/phone.yml");
const script = read("apps/phone/signing/build-signed.sh");
const gradle = read("apps/phone/src-tauri/gen/android/app/build.gradle.kts");

/** The text of one job of a workflow. */
function job(workflow: string, name: string): string {
  const start = workflow.indexOf(`\n  ${name}:\n`);
  assert.ok(start >= 0, `job ${name} is missing`);
  const rest = workflow.slice(start + 1 + `  ${name}:\n`.length);
  const end = rest.search(/^ {0,2}\S/m);
  return end < 0 ? rest : rest.slice(0, end);
}

test("a dry run uploads a workflow artifact and touches no release", () => {
  assert.match(phone, /workflow_dispatch:\n\s+inputs:\n\s+dry_run:/);
  const dry = job(phone, "android-signed-dry-run");
  assert.match(dry, /inputs\.dry_run/);
  assert.match(dry, /build-signed\.sh/);
  assert.match(dry, /e2e-absent\.sh/);
  assert.match(dry, /upload-artifact/);
  assert.match(dry, /diff "\$RUNNER_TEMP\/releases-before" "\$RUNNER_TEMP\/releases-after"/);
  assert.doesNotMatch(dry, /gh release (create|upload|edit|delete)|git tag|contents: write/);
});

test("the desktop release neither needs the phone job nor fails without the secrets", () => {
  for (const name of ["build", "publish", "image"]) {
    assert.doesNotMatch(job(release, name), /needs:.*\bphone\b/);
  }
  const steps = job(release, "phone").split(/\n {6}- /).slice(2);
  assert.ok(steps.length > 0);
  for (const step of steps) assert.match(step, /if: steps\.signing\.outputs\.present == 'true'/);
});

test("the script checks the certificate, deletes the keystore and prints no secret", () => {
  assert.match(script, /verify --print-certs/);
  assert.match(script, /IMPERIUM_ANDROID_CERT_SHA256/);
  assert.match(script, /trap 'rm -f "\$keystore"' EXIT/);
  assert.doesNotMatch(script, /set -[a-z]*x/);
  assert.doesNotMatch(script, /echo[^\n]*\$\{?IMPERIUM_ANDROID_(KEYSTORE|KEY_)/);
});

test("Gradle signs from the environment and takes the release's version", () => {
  assert.match(gradle, /getenv\("IMPERIUM_ANDROID_KEYSTORE_FILE"\)/);
  assert.match(gradle, /versionCode = releaseCode \?:/);
  assert.match(gradle, /versionName = releaseVersion \?:/);
  assert.match(gradle, /minSdk = 24/);
  assert.doesNotMatch(gradle, /(storePassword|keyPassword) = "/);
});
