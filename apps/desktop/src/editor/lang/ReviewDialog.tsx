// A language server's edits to other files (66/E12): one diff each, nothing written until *Apply*.
// Each file is read when the dialog opens and written against that read, so a later change conflicts.

import { useEffect, useState } from "react";
import { Dialog } from "@imperium/ui";
import type { FileNeeds, LangFileEdit, FileEncoding } from "@imperium/protocol";

import { attachedToken, NOT_CONNECTED } from "../../daemon/userCall.ts";
import { writeFile } from "../../files/bridge.ts";
import type { ReadResult } from "../../files/content.ts";
import { baseOf } from "../buffers.ts";
import { changedBlock, normalise, writeParams, type Disk } from "../save.ts";

export type Review = { review: LangFileEdit[]; refused: string[] };

type Row = { edit: LangFileEdit; path: string; ticked: boolean; before?: string; disk?: Disk; encoding?: FileEncoding; status?: string };

export function ReviewDialog({
  review,
  sessionId,
  root,
  rootPath,
  read,
  onClose,
}: {
  review: Review;
  sessionId: string;
  root: number;
  rootPath: string;
  read(root: number, path: string): Promise<ReadResult>;
  onClose(): void;
}) {
  const [rows, setRows] = useState<Row[] | null>(null);
  const [busy, setBusy] = useState(false);
  const change = (at: number, part: Partial<Row>) => setRows((all) => all && all.map((row, i) => (i === at ? { ...row, ...part } : row)));

  useEffect(() => {
    let gone = false;
    const folder = `${rootPath.replaceAll("\\", "/").replace(/\/$/, "")}/`;
    void Promise.all(
      review.review.map(async (edit): Promise<Row> => {
        const full = edit.path.replaceAll("\\", "/");
        const row: Row = { edit, path: full.startsWith(folder) ? full.slice(folder.length) : full, ticked: false };
        if (!full.startsWith(folder)) return { ...row, status: "Outside this folder, so it cannot be written here." };
        try {
          const found = await read(root, row.path);
          if (found.status !== "read" || found.view.kind !== "text" || found.view.cut !== null) return { ...row, status: "This file cannot be edited here." };
          const { disk, text, encoding } = found.view;
          // The server's edit was made from another version of the file.
          if (edit.base_hash !== undefined && disk.hash !== edit.base_hash) return { ...row, status: "The file changed; ask the server again." };
          return { ...row, ticked: !edit.harness_or_secret, before: text, disk, encoding };
        } catch {
          return { ...row, status: "This file could not be read." };
        }
      }),
    ).then((found) => !gone && setRows(found));
    return () => void (gone = true);
  }, [review]);

  const apply = async () => {
    if (!rows) return;
    setBusy(true);
    for (const [at, row] of rows.entries()) {
      if (!row.ticked || !row.disk) continue;
      const token = attachedToken();
      const base = baseOf(row.disk);
      if (token === null || !base) {
        change(at, { status: token === null ? NOT_CONNECTED : "This file cannot be saved." });
        continue;
      }
      // Ticking a guarded file, with its diff in view, is the user's confirmation.
      const needs: FileNeeds | undefined = row.disk.needs;
      try {
        await writeFile(writeParams({ sessionId, root, path: row.path }, normalise(row.edit.text), row.disk, base, row.encoding ?? "utf8", needs), token);
        change(at, { status: "Written.", ticked: false, disk: undefined });
      } catch (failure) {
        change(at, { status: `Not written: ${(failure as { message?: string }).message ?? String(failure)}`, ticked: false });
      }
    }
    setBusy(false);
  };

  return (
    <Dialog
      label="Review changes"
      title="Review changes"
      onClose={onClose}
      footer={
        <>
          <button onClick={onClose}>Close</button>
          <button disabled={busy || !rows?.some((row) => row.ticked)} onClick={() => void apply()}>
            Apply
          </button>
        </>
      }
    >
      {review.refused.map((reason, at) => (
        <p key={at} className="muted">
          Refused: {reason}
        </p>
      ))}
      {!rows && <p className="muted">Reading the files…</p>}
      {rows?.map((row, at) => (
        <section key={row.edit.path}>
          <label>
            <input type="checkbox" checked={row.ticked} disabled={busy || !row.disk} onChange={(event) => change(at, { ticked: event.target.checked })} /> {row.path}
            {row.edit.harness_or_secret && " (configures the agent or holds secrets)"}
          </label>
          {row.status && <p className="muted">{row.status}</p>}
          {row.before !== undefined && (
            <pre className="files-diff" tabIndex={0} aria-label={`Changes to ${row.path}`}>
              {changedBlock(row.before, row.edit.text)
                .map((line) => `${line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "} ${line.text}`)
                .join("\n")}
            </pre>
          )}
        </section>
      ))}
    </Dialog>
  );
}
