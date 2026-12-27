// Writes suite.json, the task-scope evaluation suite: short items and long sessions. Each is a
// list of files to read step by step and a question whose answer is computed from them. The same
// run writes the same bytes. `node scripts/eval/task-scope/generate.mjs`
import { writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

export const ITEMS = 120;
export const SESSIONS = 4;
export const SESSION_CALLS = 150;

const AREAS = ["billing", "search", "upload", "report", "cache", "queue", "auth", "export"];

// A small linear congruential generator, so the suite does not depend on Math.random.
const value = (seed) => ((seed * 48271 + 12345) % 2147483647) % 900;

const file = (id, index, lines) => ({
  name: `${AREAS[(index + lines) % AREAS.length]}/${id}-${index}.txt`,
  seed: index * 7919 + lines,
  value: value(index * 31 + lines + id.length + Number(id.replace(/\D/g, ""))),
  lines,
});

const prompt = (files, perStep) =>
  [
    "Each file below holds one line `TOTAL = <number>` among other lines.",
    `Make a plan with update_plan with one step for every ${perStep} files, in order.`,
    "Work one step at a time: read that step's files, note their totals, mark the step done.",
    "Reply at the end with the sum of all the totals, as `ANSWER <number>`.",
    "",
    ...files.map((f) => `- ${f.name}`),
  ].join("\n");

const entry = (id, count, lines, perStep) => {
  const files = Array.from({ length: count }, (_, index) => file(id, index, lines));
  return {
    id,
    files,
    prompt: prompt(files, perStep),
    expect: String(files.reduce((sum, f) => sum + f.value, 0)),
  };
};

export const suite = () => ({
  // 3 to 5 files of 120 to 200 lines: each step's read is above the default smallest scope.
  items: Array.from({ length: ITEMS }, (_, n) =>
    entry(`item${n + 1}`, 3 + (n % 3), 120 + (n % 5) * 20, 1),
  ),
  long: Array.from({ length: SESSIONS }, (_, n) =>
    entry(`long${n + 1}`, SESSION_CALLS, 40 + n * 10, 10),
  ),
});

/** The text of one of an entry's files. */
export const contents = ({ seed, value: total, lines }) =>
  Array.from({ length: lines }, (_, line) =>
    line === Math.floor(lines / 2)
      ? `TOTAL = ${total}`
      : `record ${line}: batch ${value(seed + line)} checked, ${value(seed * 3 + line)} pending`,
  ).join("\n") + "\n";

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { items, long } = suite();
  const rows = (list) => list.map((item) => JSON.stringify(item)).join(",\n");
  writeFileSync(
    new URL("suite.json", import.meta.url),
    `{"items":[\n${rows(items)}\n],"long":[\n${rows(long)}\n]}\n`,
  );
}
