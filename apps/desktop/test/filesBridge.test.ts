// Saving goes through `src/files/bridge.ts` alone, and the daemon's refusals reach it unchanged.

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { FILE_CONFLICT, isConflict, writeFile, type FilesWriteRefusal } from "../src/files/bridge.ts";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));

const sources = (dir: string): string[] =>
  readdirSync(`${SRC}${dir}`, { withFileTypes: true }).flatMap((entry) => {
    const path = dir ? `${dir}/${entry.name}` : entry.name;
    return entry.isDirectory() ? sources(path) : [path];
  });

test("only the file bridge names the save command", () => {
  const naming = sources("").filter((file) => readFileSync(`${SRC}${file}`, "utf8").includes("files_write"));
  assert.deepEqual(naming, ["files/bridge.ts"]);
});

const params = { session_id: "s1", root: 0, path: "a.txt", base: null, create: true, text: "hi", encoding: "Utf8", bom: false } as const;

test("a save names the daemon and returns what the app answers", async () => {
  const calls: unknown[] = [];
  const saved = { hash: "h", file_id: "f", size: 2, modified_ms: 1 };
  const bridge = { inside: true, invoke: async (command: string, args: Record<string, unknown>) => (calls.push([command, args]), saved) };
  assert.equal(await writeFile(params, "token", bridge), saved);
  assert.deepEqual(calls, [["files_write", { daemon: "token", params }]]);
});

test("the daemon's refusals arrive unchanged", async () => {
  for (const refusal of [
    { code: FILE_CONFLICT, message: "changed", data: { hash: "other", file_id: "f2" } },
    { code: -32012, message: "busy", data: null },
    { code: -32005, message: "confirm", data: { needs: "secret" } },
  ]) {
    const bridge = { inside: true, invoke: () => Promise.reject(refusal) };
    const got = await writeFile(params, "token", bridge).then(
      () => assert.fail("saved"),
      (error: FilesWriteRefusal) => error,
    );
    assert.equal(got, refusal);
    assert.equal(isConflict(got), refusal.code === FILE_CONFLICT);
  }
});

test("outside the desktop app nothing is sent", async () => {
  const bridge = { inside: false, invoke: () => assert.fail("invoked") };
  await assert.rejects(writeFile(params, "token", bridge), { code: null });
});
