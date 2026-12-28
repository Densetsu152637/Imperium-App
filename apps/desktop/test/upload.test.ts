import assert from "node:assert/strict";
import { test } from "node:test";

import type { DaemonClient } from "@imperium/client";

import { CHUNK_BYTES, takesUploads, uploadBlob } from "../src/sessions/upload.ts";

const client = (limit: number) => {
  const methods: string[] = [];
  const call = async (method: string) => {
    methods.push(method);
    return method === "session.upload_limit" ? { max_bytes: limit } : { upload_id: "u" };
  };
  return { call: call as unknown as DaemonClient["call"], methods };
};
const blob = new Blob([new Uint8Array(CHUNK_BYTES + 1)]);

test("the file is sent in chunks and progress is reported", async () => {
  const fake = client(1 << 30);
  const percents: number[] = [];
  await uploadBlob(fake, "s", "f", blob, () => false, (percent) => percents.push(percent));
  assert.deepEqual(fake.methods, ["session.upload_limit", "session.upload_start", "session.upload_chunk", "session.upload_chunk", "session.upload_finish"]);
  assert.equal(percents.at(-1), 100);
});

test("nothing is read or started over the limit", async () => {
  const fake = client(1);
  await assert.rejects(uploadBlob(fake, "s", "f", blob, () => false, () => {}), /attachment_max_mib/);
  assert.deepEqual(fake.methods, ["session.upload_limit"]);
});

test("the daemon is told when cancelled", async () => {
  const fake = client(1 << 30);
  await assert.rejects(uploadBlob(fake, "s", "f", blob, () => true, () => {}), /cancelled/);
  assert.equal(fake.methods.at(-1), "session.upload_cancel");
});

test("uploads are used only with a daemon that has them", () => {
  const at = (minor: number) => ({ daemon: { protocol: { major: 0, minor } } }) as unknown as DaemonClient;
  assert.equal(takesUploads(at(130)), false);
  assert.equal(takesUploads(at(131)), true);
});

test("more files than the daemon allows open at once all arrive", async () => {
  let open = 0;
  const call = async (method: string) => {
    await new Promise((resolve) => setImmediate(resolve));
    if (method === "session.upload_start") {
      if (open >= 8) throw new Error("at most 8 uploads may be open at once");
      open++;
    }
    if (method === "session.upload_finish") open--;
    return method === "session.upload_limit" ? { max_bytes: 1 << 30 } : { upload_id: "u" };
  };
  const fake = { call: call as unknown as DaemonClient["call"] };
  const all = Array.from({ length: 12 }, (_, n) => uploadBlob(fake, "s", `f${n}`, blob, () => false, () => {}));
  assert.equal((await Promise.all(all)).length, 12);
});
