import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import { buildPin } from "./cursus-pin.mjs";

const bytes = Buffer.from("fixture archive");
const sha256 = createHash("sha256").update(bytes).digest("hex");
const signer = "example/example/.github/workflows/release.yml";
const attested = (by) => [
  {
    verificationResult: {
      statement: { subject: [{ digest: { sha256 } }] },
      signature: { certificate: { buildSignerURI: `https://github.com/${by}@refs/tags/v1` } },
    },
  },
];
const pin = (attestations) =>
  buildPin({
    repository: "example/example",
    tag: "v1",
    signer,
    assets: [{ platform: "test-x64", name: "a.tar.gz", bytes, attestations }],
  });

test("an attested archive is pinned by its hash", () => {
  assert.equal(pin(attested(signer)).release.assets[0].sha256, sha256);
});

test("a missing attestation fails", () => {
  assert.throws(() => pin([]), /no attestation/);
});

test("another signer fails", () => {
  assert.throws(() => pin(attested("other/repo/.github/workflows/release.yml")), /not by/);
});
