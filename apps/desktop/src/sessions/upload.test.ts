import { describe, expect, it, vi } from "vitest";
import type { DaemonClient } from "@imperium/client";
import { CHUNK_BYTES, takesUploads, uploadBlob } from "./upload";

const client = (limit: number) => {
  const call = vi.fn(async (method: string) => (method === "session.upload_limit" ? { max_bytes: limit } : { upload_id: "u" }));
  return { call } as unknown as Pick<DaemonClient, "call"> & { call: typeof call };
};
const methods = (fake: { call: { mock: { calls: unknown[][] } } }) => fake.call.mock.calls.map((args) => args[0]);
const blob = new Blob([new Uint8Array(CHUNK_BYTES + 1)]);

describe("uploadBlob", () => {
  it("sends the file in chunks and reports progress", async () => {
    const fake = client(1 << 30);
    const percents: number[] = [];
    await uploadBlob(fake, "s", "f", blob, () => false, (percent) => percents.push(percent));
    expect(methods(fake)).toEqual(["session.upload_limit", "session.upload_start", "session.upload_chunk", "session.upload_chunk", "session.upload_finish"]);
    expect(percents.at(-1)).toBe(100);
  });

  it("reads and starts nothing over the limit", async () => {
    const fake = client(1);
    await expect(uploadBlob(fake, "s", "f", blob, () => false, () => {})).rejects.toThrow("attachment_max_mib");
    expect(methods(fake)).toEqual(["session.upload_limit"]);
  });

  it("tells the daemon when cancelled", async () => {
    const fake = client(1 << 30);
    await expect(uploadBlob(fake, "s", "f", blob, () => true, () => {})).rejects.toThrow("cancelled");
    expect(methods(fake).at(-1)).toBe("session.upload_cancel");
  });

  it("is used only with a daemon that has it", () => {
    const at = (minor: number) => ({ daemon: { protocol: { major: 0, minor } } }) as unknown as DaemonClient;
    expect(takesUploads(at(130))).toBe(false);
    expect(takesUploads(at(131))).toBe(true);
  });
});
