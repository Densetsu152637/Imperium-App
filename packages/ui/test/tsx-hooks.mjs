import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

import { transformWithOxc } from "vite";

export async function load(url, context, nextLoad) {
  if (!url.startsWith("file:")) return nextLoad(url, context);
  const path = url.split("?")[0];
  // A component imports its own stylesheet, which Vite bundles; node has no use for the styles.
  if (path.endsWith(".css")) return { format: "module", source: "", shortCircuit: true };
  if (!path.endsWith(".tsx")) return nextLoad(url, context);
  const file = fileURLToPath(url);
  const source = await readFile(file, "utf8");
  const result = await transformWithOxc(source, file, { lang: "tsx", jsx: { runtime: "automatic" } });
  return { format: "module", source: result.code, shortCircuit: true };
}
