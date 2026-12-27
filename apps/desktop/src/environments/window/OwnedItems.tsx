// What deleting the environment removes and keeps, and the user's choice for each folder.

import type { OwnedItem } from "@imperium/protocol";

/** The `keep` and `force` lists for `items`, `flipped` naming the folders whose fate the user changed. */
export function deleteChoices(items: OwnedItem[], flipped: ReadonlySet<string>) {
  const folders = items.filter((item) => item.kind !== "branch");
  return {
    keep: folders.filter((i) => (i.fate === "kept") !== flipped.has(i.path)).map((i) => i.path),
    force: folders.filter((i) => i.fate === "kept" && flipped.has(i.path)).map((i) => i.path),
  };
}

export function OwnedItems({
  items,
  flipped,
  onFlip,
}: {
  items: OwnedItem[];
  flipped: ReadonlySet<string>;
  onFlip: (path: string) => void;
}) {
  if (items.length === 0) return null;
  return (
    <ul aria-label="What deleting does">
      {items.map((item) => (
        <li key={`${item.kind}:${item.path}`}>
          <code>{item.path}</code>: {item.fate === "removed" ? "removed" : "kept"}
          {item.reason ? ` (${item.reason})` : ""}
          {item.ignored_files && item.fate === "removed" ? ", ignored files in it are deleted too" : ""}
          {item.kind !== "branch" && (
            <label>
              <input type="checkbox" checked={flipped.has(item.path)} onChange={() => onFlip(item.path)} />
              {item.fate === "removed" ? "Keep" : "Remove anyway"}
            </label>
          )}
        </li>
      ))}
    </ul>
  );
}
