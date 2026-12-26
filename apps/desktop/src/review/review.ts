// The review pane's wording and counting (`session.review`): checkpoints as a picker shows them,
// diff lines by kind, and a file's added and removed line counts.

import type { ReviewFile, SessionCheckpoint } from "@imperium/protocol";

/** A checkpoint as the "since" picker and the rewind menu name it. */
export function checkpointLabel(checkpoint: SessionCheckpoint, first: boolean): string {
  if (checkpoint.kind === "rewind") return `#${checkpoint.number} · before a rewind`;
  const line = checkpoint.prompt.split("\n")[0]?.trim() ?? "";
  const shown = line.length > 48 ? `${line.slice(0, 48)}…` : line;
  const prefix = first ? `#${checkpoint.number} · session start` : `#${checkpoint.number}`;
  return shown ? `${prefix} · before “${shown}”` : prefix;
}

export type LineKind = "add" | "del" | "ctx";

/** A diff line's kind, from its leading `+`, `-`, or space. */
export function lineKind(line: string): LineKind {
  if (line.startsWith("+")) return "add";
  if (line.startsWith("-")) return "del";
  return "ctx";
}

/** Lines added and removed in a file's hunks. */
export function lineCounts(file: ReviewFile): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      const kind = lineKind(line);
      if (kind === "add") added += 1;
      else if (kind === "del") removed += 1;
    }
  }
  return { added, removed };
}

/** The last part of a repository's folder, to tell several apart. */
export function repoName(root: string): string {
  const parts = root.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? root;
}

/** The files of one repository. */
export function filesIn(files: ReviewFile[], repo: string): ReviewFile[] {
  return files.filter((file) => file.repo === repo);
}

/**
 * Why the review's actions (Accept, Reject, Commit, Open pull request) cannot run now, in the words
 * the pane shows beside the disabled controls; null when they can. The session's own turn comes
 * first: it outlasts an action of the pane's.
 */
export function reviewBlocked(busy: boolean, working: boolean): string | null {
  if (busy) return "The session is working: accept, reject and commit when its turn ends.";
  if (working) return "Working…";
  return null;
}

/** The top and bottom edge of something on screen, in pixels. */
export type Edges = { top: number; bottom: number };

/** The room kept between what was scrolled to and the edge of its panel, in pixels: a changed line is never flush with the edge or cut by a part of a pixel. */
export const LINE_MARGIN = 8;

/**
 * How far a panel that shows `view` scrolls so that a file's first changed line shows whole: 0
 * when the file's `name` and the `line` already do. Else the name goes to the top (LINE_MARGIN
 * under the edge) with the diff under it, and when the panel is too low for both, further, until
 * the line shows with LINE_MARGIN under it: the line comes before the name.
 */
export function revealOffset(view: Edges, name: Edges, line: Edges): number {
  if (name.top >= view.top && line.bottom <= view.bottom) return 0;
  const toName = name.top - LINE_MARGIN - view.top;
  return toName + Math.max(0, line.bottom - toName + LINE_MARGIN - view.bottom);
}

const height = ({ top, bottom }: Edges): number => bottom - top;

function nearestOffset(view: Edges, target: Edges): number {
  if (target.top < view.top) return target.top - view.top;
  return Math.max(0, target.bottom - view.bottom);
}

/**
 * Reveal a linked Review destination without moving an already visible filename and line.
 * Fit the pane and its active divider when possible. For a taller pane, move only enough to
 * reveal the filename and changed line with margin, prioritizing the line if both cannot fit.
 */
export function reviewRailOffset(view: Edges, panel: Edges, name: Edges, line: Edges, divider?: Edges): number {
  if (name.top >= view.top && line.bottom <= view.bottom) return 0;
  const room = height(view);
  if (height(panel) <= room) {
    const withDivider = divider
      ? { top: Math.min(panel.top, divider.top), bottom: Math.max(panel.bottom, divider.bottom) }
      : panel;
    return nearestOffset(view, height(withDivider) <= room ? withDivider : panel);
  }
  const pair = { top: name.top, bottom: line.bottom };
  const target = height(pair) <= room ? pair : line;
  const margin = Math.max(0, Math.min(LINE_MARGIN, (room - height(target)) / 2));
  return nearestOffset(view, { top: target.top - margin, bottom: target.bottom + margin });
}
