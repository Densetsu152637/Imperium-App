#!/usr/bin/env node
// Writes the cursus-server pin (crates/imperium-local/src/cursus_pin.json) from release archives and
// the output of `gh attestation verify <archive> --format json` for each. It refuses an archive
// with no attestation of its bytes, or one signed by another workflow.
//
//   node scripts/cursus-pin.mjs --repository owner/name --tag v1 --signer owner/name/.github/workflows/release.yml \
//     --asset windows-x64:path/to/archive.zip:path/to/attestation.json[:cuda] ...
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { basename } from "node:path";
import { pathToFileURL } from "node:url";

/** Throws unless `attestations` hold one of `sha256`, signed by the `signer` workflow. */
export function checkAttestation(attestations, sha256, signer) {
  if (!signer) throw new Error("name the signer workflow");
  const matching = (Array.isArray(attestations) ? attestations : []).filter((entry) =>
    entry?.verificationResult?.statement?.subject?.some((subject) => subject?.digest?.sha256 === sha256),
  );
  if (matching.length === 0) throw new Error(`no attestation of ${sha256}`);
  const prefix = `https://github.com/${signer}@`;
  const signed = matching.some((entry) =>
    entry.verificationResult.signature?.certificate?.buildSignerURI?.startsWith(prefix),
  );
  if (!signed) throw new Error(`${sha256} is attested, but not by ${signer}`);
}

/** The pin for `assets` (`{ platform, name, bytes, attestations, cuda }`), every one checked. */
export function buildPin({ repository, tag, signer, assets, revoked = [] }) {
  if (!repository || !tag || assets.length === 0) throw new Error("name the repository, tag and assets");
  return {
    release: {
      repository,
      tag,
      assets: assets.map(({ platform, name, bytes, attestations, cuda = false }) => {
        const sha256 = createHash("sha256").update(bytes).digest("hex");
        checkAttestation(attestations, sha256, signer);
        return { platform, name, sha256, cuda };
      }),
    },
    revoked,
  };
}

function main(argv) {
  const options = { assets: [] };
  for (let index = 0; index < argv.length; index += 2) {
    const [flag, value] = [argv[index], argv[index + 1]];
    if (flag === "--asset") {
      // Split from the left on ":" except a Windows drive letter.
      const [platform, archive, attestation, cuda] = value.split(/:(?![\\/])/);
      options.assets.push({
        platform,
        name: basename(archive),
        bytes: readFileSync(archive),
        attestations: JSON.parse(readFileSync(attestation, "utf8")),
        cuda: cuda === "cuda",
      });
    } else if (["--repository", "--tag", "--signer"].includes(flag)) {
      options[flag.slice(2)] = value;
    } else {
      throw new Error(`unknown option ${flag}`);
    }
  }
  process.stdout.write(`${JSON.stringify(buildPin(options), null, 2)}\n`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`cursus-pin: ${error.message}\n`);
    process.exitCode = 1;
  }
}
