import type { OwnedItem } from "@imperium/protocol";

/** The `keep` and `force` lists for `items`, `flipped` naming the folders whose fate the user changed. */
export function deleteChoices(items: OwnedItem[], flipped: ReadonlySet<string>) {
  const folders = items.filter((item) => item.kind !== "branch");
  return {
    keep: folders.filter((i) => (i.fate === "kept") !== flipped.has(i.path)).map((i) => i.path),
    force: folders.filter((i) => i.fate === "kept" && flipped.has(i.path)).map((i) => i.path),
  };
}
