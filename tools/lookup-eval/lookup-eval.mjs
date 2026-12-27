#!/usr/bin/env node
// Runs the two arms of the lookup comparison, measures the reference server and writes the record.
// See README.md.

import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";
import { parseArgs, promisify } from "node:util";
import { LOOKUP_SCHEMA, checkRecord, isCorrect, judge, lookupCalls, median } from "./score.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const run = promisify(execFile);

export function loadSets(folder = path.join(here, "sets")) {
  const sets = {};
  for (const kind of ["definition", "signature", "control"]) {
    const set = JSON.parse(fs.readFileSync(path.join(folder, `${kind}.json`), "utf8"));
    sets[kind] = set.items.map((item) => ({
      ...item,
      prompt: set.prompt.replace("{term}", () => item.term).replace("{language}", () => item.language),
    }));
  }
  return sets;
}

/** The core packs the lock names, with their versions. */
export function corePacks(lockText) {
  return lockText
    .split("[[pack]]")
    .slice(1)
    .filter((block) => /^tier = "core"/m.test(block))
    .map((block) => ({
      name: /^name = "([^"]+)"/m.exec(block)[1],
      version: /^version = "([^"]+)"/m.exec(block)[1],
    }));
}

/** The built packs under `--packs` (`<dir>/<pack>/<version>/pack.db`) at the lock's versions. */
export function findPacks(dir, lockText) {
  return corePacks(lockText).map(({ name, version }) => {
    const file = path.resolve(dir, name, version, "pack.db");
    if (!fs.existsSync(file)) throw new Error(`no built pack ${name} ${version} under --packs`);
    const sha256 = createHash("sha256").update(fs.readFileSync(file)).digest("hex");
    return { name, version, sha256, file };
  });
}

/** A self-contained `IMPERIUM_HOME` with the packs installed and the server setting on. */
export function makeHome(home, packs) {
  fs.mkdirSync(path.join(home, "config"), { recursive: true });
  fs.mkdirSync(path.join(home, "workspace"), { recursive: true });
  fs.writeFileSync(
    path.join(home, "config", "config.toml"),
    "[mcp.builtin.lookup]\nenabled = true\n",
  );
  const lookup = path.join(home, "data", "lookup");
  const markers = {};
  for (const pack of packs) {
    const folder = path.join(lookup, "packs", pack.name, pack.version);
    fs.mkdirSync(folder, { recursive: true });
    fs.copyFileSync(pack.file, path.join(folder, "pack.db"));
    // Zero times and size make the daemon hash the file before it serves it.
    markers[pack.name] = { version: pack.version, sha256: pack.sha256, size: 0, modified: 0, hashed_at: 0 };
  }
  fs.writeFileSync(path.join(lookup, "state.json"), JSON.stringify({ packs: markers }));
}

/** The reference server on its own, over stdio. */
export async function startServer(command, packs) {
  const args = ["lookup-serve"];
  for (const pack of packs) args.push("--pack", pack.file, "--sha256", pack.sha256);
  const child = spawn(command, args, { stdio: ["pipe", "pipe", "ignore"] });
  await once(child, "spawn");
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let id = 0;
  const request = async (method, params) => {
    id += 1;
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    const { value, done } = await lines.next();
    if (done) throw new Error("the reference server stopped");
    const reply = JSON.parse(value);
    if (reply.error || reply.result?.isError) throw new Error("the reference server refused a call");
    return reply.result;
  };
  await request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "lookup-eval", version: "1" } });
  return {
    lookup: (query) => request("tools/call", { name: "lookup", arguments: { query } }),
    close: () => child.kill(),
  };
}

/** The first call of a fresh server (cold), one warm-up, then the median of every query. */
export async function measureLatency(server, queries, now = () => performance.now()) {
  const time = async (query) => {
    const start = now();
    await server.lookup(query);
    return now() - start;
  };
  const cold = await time(queries[0]);
  await time(queries[0]);
  const warm = [];
  for (const query of queries) warm.push(await time(query));
  return { warm_median_ms: median(warm), cold_ms: cold, calls: warm.length };
}

/** The answer keys no pack passage holds: such a key is a mistake in the set, not in the model. */
export async function unsupportedKeys(server, sets) {
  const missing = [];
  for (const kind of ["definition", "signature"]) {
    for (const item of sets[kind]) {
      const result = await server.lookup(item.term);
      const text = (result.structuredContent?.passages ?? []).map((p) => p.text).join("\n");
      if (!isCorrect(kind, text, item.keys)) missing.push(`${kind}: ${item.term}`);
    }
  }
  return missing;
}

/** The arguments of one headless run. Only the `with` arm passes the flag that offers lookup. */
export function runArgs(options, home, prompt, arm) {
  const args = ["run", "--headless", "--json", "--task", prompt, "--workspace", path.join(home, "workspace"),
    "--root-model", options.rootModel, "--model-id", options.model, "--sandbox", "none"];
  if (options.local) args.push("--local");
  if (options.apiKeyEnv) args.push("--api-key-env", options.apiKeyEnv);
  if (arm === "with") args.push("--flag", "lookup=true");
  return args;
}

async function headless(options, home, prompt, arm) {
  const env = { ...process.env, IMPERIUM_HOME: home };
  let stdout;
  try {
    ({ stdout } = await run(options.imperium, runArgs(options, home, prompt, arm), { env, maxBuffer: 64 * 1024 * 1024 }));
  } catch (error) {
    // A run that did not complete still prints its result.
    stdout = error.stdout;
  }
  try {
    return JSON.parse(stdout);
  } catch {
    return { exit_reason: "error" };
  }
}

/** Both arms, one run at a time, on one model. */
export async function runArms(sets, once_) {
  const arms = { without: { definition: "", signature: "", control_calls: "" }, with: { definition: "", signature: "", control_calls: "" } };
  let errors = 0;
  for (const kind of ["definition", "signature", "control"]) {
    for (const item of sets[kind]) {
      for (const arm of ["without", "with"]) {
        const result = await once_(item.prompt, arm);
        const done = result.exit_reason === "completed";
        if (!done) errors += 1;
        else {
          const offered = (result.tools ?? []).some((t) => /(^|__)lookup$/.test(t.function?.name ?? ""));
          if (offered !== (arm === "with")) {
            throw new Error(`the lookup tool was ${offered ? "offered in" : "missing from"} the ${arm} arm`);
          }
        }
        if (kind === "control") {
          arms[arm].control_calls += lookupCalls(result.transcript) > 0 ? "1" : "0";
        } else {
          arms[arm][kind] += done && isCorrect(kind, result.final_reply, item.keys) ? "1" : "0";
        }
      }
    }
  }
  return { arms, errors };
}

export function buildRecord({ model, packs, arms, latency, errors }) {
  const judged = judge({ arms, latency, errors });
  return {
    model,
    packs: packs.map(({ name, version, sha256 }) => ({ name, version, sha256 })),
    lookup_schema: LOOKUP_SCHEMA,
    errors,
    arms,
    latency,
    ...judged,
  };
}

async function main(argv) {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      packs: { type: "string" },
      server: { type: "string", default: "imperium-core" },
      imperium: { type: "string", default: "imperium" },
      "root-model": { type: "string" },
      "model-id": { type: "string" },
      "api-key-env": { type: "string" },
      local: { type: "boolean", default: false },
      "ci-latency": { type: "string" },
      out: { type: "string", default: path.join(root, "docs/eval/lookup-l8.json") },
    },
  });
  const command = positionals[0];
  if (command === "check") {
    const problems = checkRecord(JSON.parse(fs.readFileSync(positionals[1] ?? values.out, "utf8")));
    for (const problem of problems) console.error(problem);
    return problems.length ? 1 : 0;
  }
  if (!["run", "latency", "verify-keys"].includes(command) || !values.packs) {
    console.error("usage: lookup-eval.mjs run|latency|verify-keys --packs <dir> ... | check [record]");
    return 2;
  }
  if (command === "run" && (!values["root-model"] || !values["model-id"])) {
    console.error("run needs --root-model and --model-id");
    return 2;
  }
  const sets = loadSets();
  const packs = findPacks(values.packs, fs.readFileSync(path.join(root, "packs/lookup.lock"), "utf8"));
  const queries = [...sets.definition, ...sets.signature].map((item) => item.term);
  const server = await startServer(values.server, packs);
  let reference;
  try {
    // Latency first: nothing has touched the fresh server, so its first call is the cold one.
    reference = await measureLatency(server, queries);
    if (command === "latency") {
      console.log(JSON.stringify(reference));
      return 0;
    }
    const missing = await unsupportedKeys(server, sets);
    for (const item of missing) console.error(`no pack passage holds the key of ${item}`);
    if (missing.length) return 1;
    if (command === "verify-keys") return 0;
  } finally {
    server.close();
  }
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "lookup-eval-"));
  try {
    makeHome(home, packs);
    const options = {
      imperium: values.imperium,
      rootModel: values["root-model"],
      model: values["model-id"],
      apiKeyEnv: values["api-key-env"],
      local: values.local,
    };
    const { arms, errors } = await runArms(sets, (prompt, arm) => headless(options, home, prompt, arm));
    const ci = values["ci-latency"] ? JSON.parse(fs.readFileSync(values["ci-latency"], "utf8")) : null;
    const record = buildRecord({ model: options.model, packs, arms, latency: { reference, ci }, errors });
    fs.mkdirSync(path.dirname(values.out), { recursive: true });
    fs.writeFileSync(values.out, `${JSON.stringify(record, null, 2)}\n`);
    console.log(`${record.verdict}: ${record.reasons.join("; ")}`);
    return 0;
  } finally {
    // The home holds only copies; a daemon still closing may keep a file open.
    try {
      fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 1000 });
    } catch {
      console.error("the temporary home could not be removed");
    }
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).then(
    (code) => {
      process.exitCode = code;
    },
    (error) => {
      console.error(error.message);
      process.exitCode = 1;
    },
  );
}
