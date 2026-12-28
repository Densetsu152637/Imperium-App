import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

// The shell's access control: the page may call the app's own commands and nothing else, under
// the plan's D2 content security policy.

const tauri = new URL("../src-tauri/", import.meta.url);
const read = (path: string) => readFileSync(new URL(path, tauri), "utf8");

const conf = JSON.parse(read("tauri.conf.json")) as {
  identifier: string;
  productName: string;
  app: { security: { csp: string } };
};
const capability = JSON.parse(read("capabilities/default.json")) as { permissions: string[] };

test("the app identifier and product name are the plan's", () => {
  assert.equal(conf.identifier, "io.github.densetsu152637.imperium.phone");
  assert.equal(conf.productName, "Imperium");
  const gradle = readFileSync(new URL("gen/android/app/build.gradle.kts", tauri), "utf8");
  assert.ok(gradle.includes(`applicationId = "${conf.identifier}"`));
});

test("the CSP allows no network origin", () => {
  assert.equal(
    conf.app.security.csp,
    "default-src 'self'; connect-src ipc: http://ipc.localhost; img-src 'self' data:; media-src 'self' data:",
  );
});

test("the commands in build.rs, lib.rs and the capability are the same list", () => {
  const listed = /const COMMANDS: &\[&str\] = &\[([^\]]*)\];/.exec(read("build.rs"));
  assert.ok(listed, "build.rs lists no commands");
  const built = [...listed[1]!.matchAll(/"(\w+)"/g)].map((m) => m[1]!).sort();
  // The end-to-end job's command exists only in a build with that feature, so it is in neither list.
  const released = read("src/lib.rs").replace(/#\[cfg\(feature = "e2e"\)\]\s*e2e::e2e_pet_shown,/, "");
  const handler = /generate_handler!\[([^\]]*)\]/.exec(released);
  assert.ok(handler, "lib.rs registers no handler");
  const registered = handler[1]!.split(",").map((s) => s.trim()).filter(Boolean).sort();
  const granted = capability.permissions.map((p) => p.replace(/^allow-/, "").replaceAll("-", "_")).sort();
  assert.deepEqual(registered, built);
  assert.deepEqual(granted, built);
  assert.ok(capability.permissions.every((p) => p.startsWith("allow-")), "only the app's own commands");
});

test("no fs, shell, http or dialog plugin is used", () => {
  const forbidden = /plugin-(fs|shell|http|dialog)\b|core:(webview|window)/;
  assert.doesNotMatch(read("Cargo.toml"), forbidden);
  for (const file of readdirSync(new URL("capabilities/", tauri))) {
    assert.doesNotMatch(read(`capabilities/${file}`), forbidden, file);
  }
  const pkg = readFileSync(new URL("../package.json", import.meta.url), "utf8");
  assert.doesNotMatch(pkg, forbidden);
});

test("the page cannot open links itself: the opener is called by the app's own command only", () => {
  assert.match(read("src/lib.rs"), /open_js_links_on_click\(false\)/);
  assert.ok(capability.permissions.every((permission) => !permission.includes("opener:")));
  assert.doesNotMatch(readFileSync(new URL("../package.json", import.meta.url), "utf8"), /plugin-opener/);
});

test("the end-to-end entry point is behind a feature that is off and refuses a release build", () => {
  // The phone workflow also builds a release APK and looks for it there (ci/e2e-absent.sh).
  const manifest = read("Cargo.toml");
  assert.match(manifest, /^e2e = \[\]$/m);
  assert.doesNotMatch(manifest, /^default\s*=/m);
  const lib = read("src/lib.rs");
  const uses = [...lib.matchAll(/^.*\be2e\b(?!`).*$/gm)].map((match) => match[0].trim());
  const gate = '#[cfg(feature = "e2e")]';
  assert.deepEqual(uses, [
    gate,
    "mod e2e;",
    // The device's own lock, only without the feature.
    '#[cfg(all(mobile, not(feature = "e2e")))]',
    '#[cfg(all(desktop, not(feature = "e2e")))]',
    // The authenticator that always says yes, and the entry point.
    gate,
    gate,
    "e2e::start(app.handle().clone());",
    gate,
    "e2e::e2e_pet_shown,",
  ]);
  assert.match(lib, /#\[cfg\(feature = "e2e"\)\]\r?\nmod e2e;/);
  assert.match(read("src/e2e.rs"), /#\[cfg\(not\(debug_assertions\)\)\]\r?\ncompile_error!/);
  // The page may call the job's command only through what the feature itself adds.
  assert.match(read("build.rs"), /var_os\("CARGO_FEATURE_E2E"\)\.is_some\(\) \{\s*commands\.push\("e2e_pet_shown"\);/);
  assert.match(read("src/e2e.rs"), /add_capability\(CAPABILITY\)/);
  assert.match(read("src/e2e.rs"), /"permissions":\["allow-e2e-pet-shown"\]/);
  assert.ok(capability.permissions.every((permission) => !permission.includes("e2e")));
});

test("the end-to-end scripts look for what the app writes and reads", () => {
  const entry = read("src/e2e.rs");
  const script = (name: string) => readFileSync(new URL(`ci/${name}`, import.meta.url), "utf8");
  const value = (name: string) => new RegExp(`const ${name}: &str = "([^"]+)";`).exec(entry)?.[1];
  assert.ok(script("android-e2e.sh").includes(`uri_name=${value("URI_FILE")}\n`));
  assert.ok(script("android-e2e.sh").includes(`app_id=${conf.identifier}`));
  assert.ok(script("e2e-absent.sh").includes(`mark=${value("LOG_MARK")}\n`));
});

test("the notification step runs the job the app schedules, declared with its permissions", () => {
  const java = "gen/android/app/src/main/java/io/github/densetsu152637/imperium/phone/";
  const id = /const val JOB_ID = (\d+)/.exec(read(`${java}BackgroundCheck.kt`))?.[1];
  const script = readFileSync(new URL("ci/android-e2e.sh", import.meta.url), "utf8");
  assert.ok(script.includes(`jobscheduler run -f "$app_id" ${id}`));
  assert.match(read(`${java}BackgroundCheck.kt`), /setPersisted\(true\)/);
  const manifest = read("gen/android/app/src/main/AndroidManifest.xml");
  assert.match(manifest, /android:name="\.ApprovalJob"\s+android:exported="false"\s+android:permission="android\.permission\.BIND_JOB_SERVICE"/);
  assert.match(manifest, /POST_NOTIFICATIONS/);
  // A job that waits for a network is refused without it, from Android 14.
  assert.match(manifest, /android\.permission\.ACCESS_NETWORK_STATE/);
  assert.match(read("gen/android/app/proguard-rules.pro"), /-keep class [\w.]+\.ApprovalCheck/);
  assert.ok(capability.permissions.every((permission) => !permission.includes("notification:")));
});

test("each Android plugin class has a plugin name of its own", () => {
  // Android keeps one class per name: a second registration replaces the first without a word.
  const lib = read("src/lib.rs");
  const builder = (name: string) => new RegExp(`fn \\w+\\(\\) -> TauriPlugin<Wry> \\{\\s*tauri::plugin::Builder::new\\("${name}"\\)[\\s\\S]*?\\.build\\(\\)`).exec(lib)?.[0] ?? "";
  assert.match(builder("phone-background"), /schedule\(&api\)/);
  assert.doesNotMatch(builder("phone-background"), /credentials\(/);
  assert.match(builder("phone-shell"), /credentials\(api\)/);
  assert.doesNotMatch(builder("phone-shell"), /schedule\(&api\)/);
  const registrations = [lib, read("src/credential/android.rs")].join("").match(/register_android_plugin\(/g);
  assert.equal(registrations?.length, 2, "a new Android class needs its own plugin name, and a line here");
});

test("every command the page and the injected plugin scripts call has a permission", () => {
  const permissions = ["default", "mobile"].flatMap(
    (name) => (JSON.parse(read(`capabilities/${name}.json`)) as { permissions: string[] }).permissions,
  );
  const source = fileURLToPath(new URL("../src", import.meta.url));
  const page = readdirSync(source, { recursive: true, encoding: "utf8" })
    .filter((file) => /\.tsx?$/.test(file))
    .map((file) => readFileSync(join(source, file), "utf8"))
    .join("\n");
  const kebab = (name: string) => name.replace(/[A-Z]/g, (letter) => `-${letter}`).replaceAll("_", "-").toLowerCase();

  // The app's own commands: `invoke("x")`, and `command("x")` of bridge/native.ts.
  const own = [...page.matchAll(/\b(?:invoke|command)(?:<[^()]*>)?\(\s*"([^"]+)"/g)].map((match) => match[1]!);
  assert.ok(own.includes("app_ready") && own.includes("pair"), "the scan finds the page's calls");
  // e2e_pet_shown is allowed by the end-to-end build's own capability only.
  const needed = own.filter((name) => name !== "e2e_pet_shown").map((name) => `allow-${kebab(name)}`);

  // Plugin commands the page imports.
  for (const [, names, plugin] of page.matchAll(/import \{([^}]*)\} from "@tauri-apps\/plugin-([^"]+)"/g)) {
    for (const name of names!.split(",").map((part) => part.trim())) {
      if (/^[a-z]/.test(name)) needed.push(`${plugin}:allow-${kebab(name)}`);
    }
  }

  // Plugin commands called by scripts the plugins inject, read from the pinned versions' sources.
  // The opener injects one only with link clicks on, which the test above keeps off.
  const lock = readFileSync(new URL("../../../Cargo.lock", import.meta.url), "utf8");
  for (const [plugin, version] of [["notification", "2.8.1"], ["barcode-scanner", "2.4.6"]]) {
    assert.match(
      lock,
      new RegExp(`name = "tauri-plugin-${plugin}"\\r?\\nversion = "${version!.replaceAll(".", "\\.")}"`),
      `tauri-plugin-${plugin} changed: check what its injected script calls, then this list`,
    );
  }
  needed.push("notification:allow-is-permission-granted");

  assert.deepEqual(needed.filter((permission) => !permissions.includes(permission)), []);
});

test("the iOS smoke script waits for the ready line in the app's unified log", () => {
  // Tauri on iOS redirects stderr to os_log under the bundle id, so simctl's output files miss it.
  const smoke = readFileSync(new URL("ci/ios-smoke.sh", import.meta.url), "utf8");
  assert.ok(smoke.includes(`app_id=${conf.identifier}`));
  assert.match(smoke, /log show [\s\S]*?--predicate "subsystem == \\"\$app_id\\""/);
  assert.match(smoke, /grep -q "\$ready" "\$out\/ios-oslog\.txt"/);
});
