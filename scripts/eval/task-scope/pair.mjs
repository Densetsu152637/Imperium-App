// Runs the suite with task scopes off and on against one model and prints the paired report.
//
//   node scripts/eval/task-scope/pair.mjs --model <name> --root-model <url>[#<id>]
//     --context-tokens <n> [--imperium <path>] [--sessions items|long|all] [--limit <n>]
//     [--targets <file.json>] [--out <file.json>]
//
// It only calls `imperium run`, so it reaches nothing but the endpoint you name. Run one model at
// a time. `--targets` is {"<metric>": <most allowed on/off ratio>} for the long sessions.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { contents } from "./generate.mjs";

export const MIN_ITEMS = 100;
export const MAX_BOUND = 2;
const ARMS = ["off", "on"];
const SUMMED = [
  "prompt_tokens",
  "cached_tokens",
  "compactions",
  "recalls",
  "refetches",
  "culled_calls",
];
const PEAKS = ["peak_context", "p95_context"];

/** Whether the run completed and its reply ends on the expected answer. */
export const passed = (item, result) =>
  result.exit_reason === "completed" &&
  new RegExp(`ANSWER\\W*${item.expect}(?!\\d)`).test(String(result.final_reply ?? ""));

const sum = (values) => values.reduce((total, v) => total + v, 0);

const armTotals = (rows) => ({
  ...Object.fromEntries(SUMMED.map((key) => [key, sum(rows.map((r) => r.figures[key] ?? 0))])),
  ...Object.fromEntries(
    PEAKS.map((key) => [key, Math.max(0, ...rows.map((r) => r.figures[key] ?? 0))]),
  ),
  fallbacks: rows
    .flatMap((r) => Object.entries(r.figures.fallbacks ?? {}))
    .reduce((all, [reason, n]) => ({ ...all, [reason]: (all[reason] ?? 0) + n }), {}),
  passed: rows.filter((r) => r.passed).length,
});

/**
 * The paired report of `runs`, a list of `{ id, off, on }` where an arm that was not run is
 * `null`. Scores are in points (percent of items passed); the bound is the 95% half-width of the
 * paired difference.
 */
export const report = (runs) => {
  const paired = runs.filter((run) => run.off && run.on);
  const notRun = Object.fromEntries(
    ARMS.map((arm) => [arm, runs.filter((run) => !run[arm]).map((run) => run.id)]),
  );
  if (paired.length === 0) return { items: 0, verdict: "not run", not_run: notRun };
  const off = armTotals(paired.map((run) => run.off));
  const on = armTotals(paired.map((run) => run.on));
  const diffs = paired.map((run) => Number(run.on.passed) - Number(run.off.passed));
  const mean = sum(diffs) / diffs.length;
  const variance =
    sum(diffs.map((d) => (d - mean) ** 2)) / Math.max(1, diffs.length - 1);
  const bound = 100 * 1.96 * Math.sqrt(variance / diffs.length);
  return {
    items: paired.length,
    off,
    on,
    token_reduction: off.prompt_tokens > 0 ? 1 - on.prompt_tokens / off.prompt_tokens : null,
    score_difference_points: 100 * mean,
    noise_bound_points: bound,
    verdict: paired.length < MIN_ITEMS || bound > MAX_BOUND ? "unproven" : "measured",
    not_run: notRun,
  };
};

/** Each target met or missed: the on/off ratio of a metric against the most allowed. */
export const judged = (measured, targets) =>
  Object.fromEntries(
    Object.entries(targets).map(([metric, most]) => {
      const off = measured.off?.[metric];
      const on = measured.on?.[metric];
      if (off === undefined || on === undefined) return [metric, "not run"];
      if (off === 0) return [metric, "not comparable"];
      return [metric, { ratio: on / off, most, met: on / off <= most }];
    }),
  );

const runArm = (item, arm, options) => {
  const dir = mkdtempSync(path.join(tmpdir(), "task-scope-"));
  try {
    const workspace = path.join(dir, "workspace");
    item.files.forEach((f) => {
      const target = path.join(workspace, f.name);
      mkdirSync(path.dirname(target), { recursive: true });
      writeFileSync(target, contents(f));
    });
    const task = path.join(dir, "task.json");
    writeFileSync(task, JSON.stringify({ id: item.id, prompt: item.prompt }));
    const flags = [
      `task_scope=${arm}`,
      "auto_compact=true",
      "auto_compact_at=0.8",
      `max_steps=${item.files.length * 2 + 20}`,
    ];
    const ran = spawnSync(
      options.imperium ?? "imperium",
      [
        "run",
        "--headless",
        "--json",
        "--local",
        ...["--task", task, "--workspace", workspace],
        ...["--root-model", options["root-model"]],
        ...["--context-tokens", options["context-tokens"]],
        ...flags.flatMap((flag) => ["--flag", flag]),
      ],
      { encoding: "utf8", maxBuffer: 1 << 28 },
    );
    const result = JSON.parse(ran.stdout);
    // A daemon that did not report the figures did not run the arm.
    if (!result.task_scope) return null;
    return { passed: passed(item, result), figures: result.task_scope };
  } catch (error) {
    process.stderr.write(`${item.id} ${arm}: not run (${error.message})\n`);
    return null;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
};

const main = () => {
  const { values: options } = parseArgs({
    options: Object.fromEntries(
      [
        "model",
        "root-model",
        "context-tokens",
        "imperium",
        "sessions",
        "limit",
        "targets",
        "out",
      ].map((name) => [name, { type: "string" }]),
    ),
  });
  const missing = ["model", "root-model", "context-tokens"].filter((name) => !options[name]);
  if (missing.length > 0) throw new Error(`missing --${missing.join(", --")}`);
  const suite = JSON.parse(readFileSync(new URL("suite.json", import.meta.url), "utf8"));
  const which = options.sessions ?? "all";
  const run = (list) =>
    list
      .slice(0, options.limit ? Number(options.limit) : list.length)
      .map((item) => ({
        id: item.id,
        ...Object.fromEntries(ARMS.map((arm) => [arm, runArm(item, arm, options)])),
      }));
  const items = report(which === "long" ? [] : run(suite.items));
  const long = report(which === "items" ? [] : run(suite.long));
  const targets = options.targets ? JSON.parse(readFileSync(options.targets, "utf8")) : null;
  const text = `${JSON.stringify(
    {
      model: options.model,
      items,
      long,
      targets: targets ? judged(long, targets) : "not run",
    },
    null,
    2,
  )}\n`;
  if (options.out) writeFileSync(options.out, text);
  process.stdout.write(text);
};

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
