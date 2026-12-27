#!/usr/bin/env node
// Runs one headless Code-mode task per shipped Ratio harness against a model on this machine:
// `emperor` and `consul` as the root harness, then `aedile`, `apparitor` and `quaestor` as the
// harness of the subagents an Emperor root delegates to. It exits 1 if a run fails, names another
// harness than the one asked for, or never spawned the subagent; 2 on bad arguments.
//
//   node scripts/eval/harness-live.mjs --endpoint 'http://127.0.0.1:8080/v1#model-id' \
//     [--api-key-env VAR] [--imperium PATH] [--report FILE] [--build-commit ID] [--timeout-s N]
//
// Every run uses a throwaway IMPERIUM_HOME and a throwaway workspace: your configuration is not
// read or changed, `--permission-mode default` denies any call that would ask, and the daemon the
// script started is stopped at the end. Hold the machine's GPU lease while it runs. Aedile's
// `Check:` command runs only in the Linux sandbox; elsewhere it is reported as not verified.

import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const USAGE =
  "usage: harness-live.mjs --endpoint <local base url>#<model id> [--api-key-env VAR] " +
  "[--imperium PATH] [--report FILE] [--build-commit ID] [--timeout-s SECONDS]";

const FILES = {
  "data.csv": "item,qty\napples,3\npears,4\nplums,5\n",
  "notes.txt": "TODO: label the jars\nthe cellar is dry\n",
};

const delegate = (brief) =>
  "Delegate this to exactly one subagent with spawn_agent; do not do it yourself. " +
  "Pass the brief below word for word, wait for the report and repeat it.\n\nBrief:\n" +
  brief;

export const CASES = [
  {
    name: "emperor",
    root: "emperor",
    prompt: "Read data.csv and state the total of the qty column.",
  },
  {
    name: "consul",
    root: "consul",
    prompt:
      "Review this plan.\n1. Read data.csv. Acceptance: the file is read.\n" +
      "2. Sum the qty column. Acceptance: the total is stated.",
  },
  {
    name: "aedile",
    root: "emperor",
    worker: "aedile",
    prompt: delegate(
      "Confirm that data.csv exists and name its columns. Change no file.\n" +
        "Check: `test -f data.csv` passes.",
    ),
  },
  {
    name: "apparitor",
    root: "emperor",
    worker: "apparitor",
    prompt: delegate(
      "Tools: read_file\nOutput: lines\n1. Read notes.txt.\n2. Reply with its lines that start with TODO.",
    ),
  },
  {
    name: "quaestor",
    root: "emperor",
    worker: "quaestor",
    prompt: delegate("Read data.csv and compute the sum of the qty column. Change no file."),
  },
];

/** Whether `url` names this machine: nothing here may send a task to another host. */
export function isLocalUrl(url) {
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  const host = parsed.hostname;
  return (
    ["http:", "https:"].includes(parsed.protocol) &&
    parsed.username === "" &&
    parsed.password === "" &&
    (host === "localhost" || host === "[::1]" || /^127(\.\d{1,3}){3}$/.test(host))
  );
}

export function parseArgs(argv) {
  const names = {
    "--endpoint": "endpoint",
    "--api-key-env": "apiKeyEnv",
    "--imperium": "imperium",
    "--report": "report",
    "--build-commit": "buildCommit",
    "--timeout-s": "timeoutS",
  };
  const options = { imperium: "imperium", timeoutS: "1800" };
  for (let i = 0; i < argv.length; i += 2) {
    const key = Object.hasOwn(names, argv[i]) ? names[argv[i]] : undefined;
    if (!key || argv[i + 1] === undefined) throw new Error(USAGE);
    options[key] = argv[i + 1];
  }
  const [url, model] = (options.endpoint ?? "").split("#");
  if (!url || !model) throw new Error(USAGE);
  if (!isLocalUrl(url)) throw new Error("--endpoint must be an http(s) URL of this machine");
  if (!/^[1-9]\d*$/.test(options.timeoutS)) throw new Error(USAGE);
  return { ...options, model };
}

export function runArguments(testCase, options, workspace) {
  const args = ["run", "--headless", "--json", "--mode", "code", "--harness", testCase.root];
  // The shipped harnesses name their model `princeps`; here that is the run's own endpoint.
  args.push("--model-alias", "princeps=root");
  if (testCase.worker) {
    args.push("--subagent-harness", `user:${testCase.worker}`, "--force-subagent-harness");
  }
  args.push("--root-model", options.endpoint, "--local", "--permission-mode", "default");
  args.push("--timeout-s", options.timeoutS, "--workspace", workspace, "--task", testCase.prompt);
  if (options.apiKeyEnv) args.push("--api-key-env", options.apiKeyEnv);
  return args;
}

/** What one run's exit status and result JSON amount to. */
export function judge(testCase, status, result) {
  const failures = [];
  const notVerified = [];
  if (!result) return { failures: [`no result (exit ${status})`], notVerified };
  if (status !== 0 || result.exit_reason !== "completed" || result.error) {
    failures.push(`the run failed (exit ${status})`);
  }
  if (result.harness?.name !== `user:${testCase.root}`) {
    failures.push(`the result does not name the harness user:${testCase.root}`);
  }
  if (testCase.worker) {
    const chosen = result.subagent_harness;
    if (chosen?.name !== `user:${testCase.worker}` || chosen.forced !== true) {
      failures.push(`the result does not name the subagent harness user:${testCase.worker}`);
    }
    const spawned = result.subagents ?? [];
    let commandsRun = true;
    if (testCase.worker === "aedile") {
      const sandbox = result.sandbox;
      commandsRun = sandbox?.available === true && sandbox.backend === "bwrap";
      if (!commandsRun) {
        notVerified.push("aedile: the Check: command (no Linux sandbox to run it in)");
      } else if (!spawned.some((s) => s.brief?.includes("Check:"))) {
        notVerified.push("aedile: the Check: command (the brief sent named none)");
      }
    }
    if (spawned.length === 0) failures.push("no subagent was spawned");
    else if (commandsRun && !spawned.some((s) => s.ok === true)) {
      failures.push("no subagent succeeded");
    }
  }
  return { failures, notVerified };
}

export function promptHash(prompt) {
  return createHash("sha256").update(prompt).digest("hex");
}

/** The report to commit. It holds no endpoint, path, reply or error text. */
export function report(rows, { buildCommit, model }) {
  const versions = [...new Set(rows.map((r) => r.version).filter(Boolean))];
  const lines = [
    "# Live harness run",
    "",
    `- Build commit: ${buildCommit}`,
    `- Imperium version: ${versions.join(", ") || "not reported"}`,
    `- Model: ${basename(model.replaceAll("\\", "/"))}`,
    "",
    "| Profile | Outcome | Prompt SHA-256 |",
    "|---|---|---|",
  ];
  for (const r of rows) {
    const outcome = r.failures.length ? `failed: ${r.failures.join("; ")}` : "passed";
    lines.push(`| ${r.name} | ${outcome} | ${r.promptHash} |`);
  }
  const notVerified = rows.flatMap((r) => r.notVerified);
  lines.push("", "Not verified:", "");
  lines.push(...(notVerified.length ? notVerified.map((n) => `- ${n}`) : ["- nothing"]));
  return `${lines.join("\n")}\n`;
}

function execImperium(command, args, env, timeoutMs) {
  const done = spawnSync(command, args, {
    env,
    encoding: "utf8",
    timeout: timeoutMs,
    maxBuffer: 256 * 1024 * 1024,
    stdio: ["ignore", "pipe", "inherit"],
  });
  if (done.error) console.error(`${command}: ${done.error.message}`);
  return { status: done.status, stdout: done.stdout ?? "" };
}

/** Runs every case in one throwaway home and returns a row per case. */
export function runAll(options, exec = execImperium) {
  const scratch = mkdtempSync(join(tmpdir(), "harness-live-"));
  const home = join(scratch, "home");
  mkdirSync(home);
  writeFileSync(join(home, "config.toml"), "[ratio]\nenabled = true\n");
  const env = { ...process.env, IMPERIUM_HOME: home };
  const timeoutMs = (Number(options.timeoutS) + 120) * 1000;
  try {
    return CASES.map((testCase) => {
      const workspace = join(scratch, testCase.name);
      mkdirSync(workspace);
      for (const [name, text] of Object.entries(FILES)) writeFileSync(join(workspace, name), text);
      console.error(`harness-live: ${testCase.name}`);
      const args = runArguments(testCase, options, workspace);
      const { status, stdout } = exec(options.imperium, args, env, timeoutMs);
      let result = null;
      try {
        result = JSON.parse(stdout);
      } catch {
        // Judged as a run with no result.
      }
      if (result?.error) console.error(`${testCase.name}: ${JSON.stringify(result.error)}`);
      return {
        name: testCase.name,
        promptHash: promptHash(testCase.prompt),
        version: result?.engine?.imperium_version,
        ...judge(testCase, status, result),
      };
    });
  } finally {
    exec(options.imperium, ["daemon", "stop"], env, 60_000);
    try {
      rmSync(scratch, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
    } catch (error) {
      console.error(`harness-live: could not delete ${scratch}: ${error.message}`);
    }
  }
}

function checkoutCommit() {
  try {
    const cwd = dirname(fileURLToPath(import.meta.url));
    return execFileSync("git", ["rev-parse", "HEAD"], { cwd, encoding: "utf8" }).trim();
  } catch {
    return "unknown";
  }
}

function main(argv) {
  let options;
  try {
    options = parseArgs(argv);
  } catch (error) {
    console.error(error.message);
    return 2;
  }
  const rows = runAll(options);
  const text = report(rows, {
    buildCommit: options.buildCommit ?? checkoutCommit(),
    model: options.model,
  });
  if (options.report) writeFileSync(options.report, text);
  console.log(text);
  return rows.some((r) => r.failures.length) ? 1 : 0;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exitCode = main(process.argv.slice(2));
}
