import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef } from "react";
import type { SessionAttachResult } from "@imperium/protocol";
import { attachToSession } from "../daemon/userCall";
import { addUploading, baseName, markFailed, markReady, pastedName, readBase64, thumbnail } from "../sessions/attachments";
import type { DaemonClient } from "@imperium/client";
import { insideTauri } from "../daemon/connection";
import type { RefObject } from "react";
import type { Chip } from "../sessions/attachments";
import type { Next } from "../sessions/keptDrafts";
import { sequence } from "../shared/cell.ts";
import { cancelChosen, chooseFiles, droppedFiles, sendChosen, takesUploads, uploadBlob, type Offer } from "../sessions/upload";

/** The most uploaded in one `session.attach`, for a daemon without chunked uploads (a message takes about 16 MiB). */
const UPLOAD_LIMIT = 12 * 1024 * 1024;

const nextKey = sequence();
export const chipKey = () => `chip-${nextKey()}`;

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** Why the app does not attach files picked or dropped on a server: they arrive as this computer's paths. */
export const ATTACH_ON_SERVER =
  "Files on this computer cannot be attached on a server yet. Paste an image, or put the file in the project on the server and mention it with @.";



type AttachmentParams = { name: string; path?: string; data?: string; mention?: boolean };
export type StageAttachment = (key: string, params: AttachmentParams, preview?: string) => Promise<void>;
type AttachmentInputs = {
  sessionId: string;
  client: DaemonClient | null;
  setChips: (next: Next<Chip[]>) => void;
  hidden: boolean;
  setDragging: (value: boolean) => void;
  root: RefObject<HTMLDivElement | null>;
  picker: RefObject<HTMLInputElement | null>;
  /** Files dropped on the composer are not attached: say why instead. */
  onRefused: () => void;
};

/** Stages, uploads and drops files into the current session's attachments. */
export function useComposerAttachments({ sessionId, client, setChips, hidden, setDragging, root, picker, onRefused }: AttachmentInputs) {
  // In a window on a server the app's paths mean nothing there: Rust uploads the files' bytes,
  // and a server too old for that keeps the refusal.
  const remote = insideTauri() && client?.daemon?.server === true;
  const chunked = takesUploads(client);
  const blocked = remote && !chunked ? ATTACH_ON_SERVER : null;
  const stage = useCallback(
    async (key: string, params: AttachmentParams, preview?: string) => {
      if (!client) {
        setChips((all) => markFailed(all, key, "Not connected to the daemon"));
        return;
      }
      try {
        const result = await attachToSession<SessionAttachResult>(client, { session_id: sessionId, ...params });
        const drawn = preview ?? (result.image_data ? await thumbnail(result.image_data) : undefined);
        setChips((all) => markReady(all, key, result, drawn));
      } catch (error) {
        setChips((all) => markFailed(all, key, message(error)));
      }
    },
    [client, sessionId, setChips],
  );

  // Runs one chunked upload into a chip; removing the chip cancels it.
  const track = useCallback(
    async (
      key: string,
      run: (progress: (percent: number) => void) => Promise<SessionAttachResult>,
      preview?: string,
    ) => {
      try {
        const result = await run((percent) => setChips((all) => all.map((chip) => (chip.key === key ? { ...chip, progress: percent } : chip))));
        const drawn = preview ?? (result.image_data ? await thumbnail(result.image_data) : undefined);
        setChips((all) => markReady(all, key, result, drawn));
      } catch (error) {
        setChips((all) => markFailed(all, key, message(error)));
      }
    },
    [setChips],
  );

  const attachChosen = useCallback(
    (offers: Offer[]) => {
      for (const offer of offers) {
        const key = chipKey();
        const cancel = () => cancelChosen(offer.id);
        setChips((all) => addUploading(all, key, offer.name).map((chip) => (chip.key === key ? { ...chip, cancel } : chip)));
        void track(key, (progress) => sendChosen(sessionId, offer.id, progress));
      }
    },
    [sessionId, setChips, track],
  );

  const attachFiles = useCallback(
    (files: File[]) => {
      files.forEach((file, index) => {
        const key = chipKey();
        const name = file.name && file.name !== "image.png" ? file.name : pastedName(file.type || "image/png", index);
        setChips((all) => addUploading(all, key, name));
        if (client && chunked) {
          let stopped = false;
          const cancel = () => {
            stopped = true;
          };
          setChips((all) => all.map((chip) => (chip.key === key ? { ...chip, cancel } : chip)));
          void (async () => {
            const preview = file.type.startsWith("image/") ? await thumbnail(file) : undefined;
            await track(key, (progress) => uploadBlob(client, sessionId, name, file, () => stopped, progress), preview);
          })();
          return;
        }
        if (file.size > UPLOAD_LIMIT) {
          setChips((all) =>
            markFailed(all, key, "Too large to upload from here (12 MB); put it in one of the session's folders and drop it from there."),
          );
          return;
        }
        void (async () => {
          const preview = file.type.startsWith("image/") ? await thumbnail(file) : undefined;
          try {
            const data = await readBase64(file);
            await stage(key, { name, data }, preview);
          } catch (error) {
            setChips((all) => markFailed(all, key, message(error)));
          }
        })();
      });
    },
    [stage, setChips, client, chunked, sessionId, track],
  );

  const attachPaths = useCallback(
    (paths: string[]) => {
      for (const path of paths) {
        const key = chipKey();
        setChips((all) => addUploading(all, key, baseName(path)));
        void stage(key, { name: baseName(path), path });
      }
    },
    [stage, setChips],
  );

  const choose = async () => {
    if (blocked !== null) return;
    if (remote) {
      attachChosen(await chooseFiles());
    } else if (insideTauri()) {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const chosen = await open({ multiple: true, directory: false, title: "Attach files" });
      if (chosen) attachPaths(Array.isArray(chosen) ? chosen : [chosen]);
    } else {
      picker.current?.click();
    }
  };


  // The dropped paths the page hears of are not used on a server: Rust recorded them itself.
  const takeDrop = useCallback(
    (paths: string[]) => {
      if (remote) void droppedFiles().then(attachChosen);
      else attachPaths(paths);
    },
    [remote, attachPaths, attachChosen],
  );

  useComposerDrop({ attachPaths: takeDrop, hidden, root, setDragging, refuse: blocked === null ? null : onRefused });
  return { stage, attachFiles, choose, blocked };
}

type DropInputs = Pick<AttachmentInputs, "hidden" | "root" | "setDragging"> & {
  attachPaths: (paths: string[]) => void;
  /** Takes the drop in place of attaching it; null when files are attached. */
  refuse: (() => void) | null;
};

function useComposerDrop({ attachPaths, hidden, root, setDragging, refuse }: DropInputs) {
  const refused = useRef(refuse);
  refused.current = refuse;
  // In the desktop app the window reports drops with their paths (the page gets no files).
  useEffect(() => {
    if (!insideTauri() || hidden) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const inside = (position: { x: number; y: number }) => {
      const box = root.current?.getBoundingClientRect();
      if (!box) return false;
      const x = position.x / window.devicePixelRatio;
      const y = position.y / window.devicePixelRatio;
      return x >= box.left && x <= box.right && y >= box.top && y <= box.bottom;
    };
    void getCurrentWebview()
      .onDragDropEvent(({ payload }) => {
        if (payload.type === "over") setDragging(refused.current === null && inside(payload.position));
        else if (payload.type === "drop") {
          setDragging(false);
          if (!inside(payload.position)) return;
          if (refused.current) refused.current();
          else attachPaths(payload.paths);
        } else if (payload.type === "leave") setDragging(false);
      })
      .then((stop) => {
        if (cancelled) stop();
        else unlisten = stop;
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [attachPaths, hidden]);
}
