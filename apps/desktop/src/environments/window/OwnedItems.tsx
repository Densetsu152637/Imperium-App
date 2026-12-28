// What deleting the environment removes and keeps, and the user's choice for each folder.

import type { OwnedItem } from "@imperium/protocol";

export { deleteChoices } from "./deleteChoices";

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
