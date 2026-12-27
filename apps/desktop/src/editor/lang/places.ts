// Where a server's absolute path lies among the session's folders, if it does.

import { pathKey } from "./server.ts";

export type Root = { index: number; path: string };

export function placeIn(roots: readonly Root[], absolute: string): { root: number; path: string } | null {
  const key = pathKey(absolute);
  if (key.split("/").includes("..")) return null;
  for (const root of roots) {
    const prefix = `${pathKey(root.path).replace(/\/$/, "")}/`;
    if (key.startsWith(prefix)) return { root: root.index, path: absolute.replace(/\\/g, "/").slice(-(key.length - prefix.length)) };
  }
  return null;
}
