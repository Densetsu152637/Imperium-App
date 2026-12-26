import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect } from "react";
import type { SessionAttachResult } from "@imperium/protocol";
import { attachToSession } from "../daemon/userCall";
import { addUploading, baseName, markFailed, markReady, pastedName, readBase64, thumbnail } from "../sessions/attachments";
import type { DaemonClient } from "@imperium/client";
import { insideTauri } from "../daemon/connection";
import type { RefObject } from "react";
import type { Chip } from "../sessions/attachments";
import type { Next } from "../sessions/keptDrafts";
import { sequence } from "../shared/cell.ts";

/** The most a browser uploads in one `session.attach` (the daemon connection takes about 16 MiB per message). */
const UPLOAD_LIMIT = 12 * 1024 * 1024;

const nextKey = sequence();
export const chipKey = () => `chip-${nextKey()}`;

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));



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
};

/** Stages, uploads and drops files into the current session's attachments. */
export function useComposerAttachments({ sessionId, client, setChips, hidden, setDragging, root, picker }: AttachmentInputs) {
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

  const attachFiles = useCallback(
    (files: File[]) => {
      files.forEach((file, index) => {
        const key = chipKey();
        const name = file.name && file.name !== "image.png" ? file.name : pastedName(file.type || "image/png", index);
        setChips((all) => addUploading(all, key, name));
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
    [stage, setChips],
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
    if (insideTauri()) {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const chosen = await open({ multiple: true, directory: false, title: "Attach files" });
      if (chosen) attachPaths(Array.isArray(chosen) ? chosen : [chosen]);
    } else {
      picker.current?.click();
    }
  };


  useComposerDrop({ attachPaths, hidden, root, setDragging });
  return { stage, attachFiles, choose };
}

type DropInputs = Pick<AttachmentInputs, "hidden" | "root" | "setDragging"> & {
  attachPaths: (paths: string[]) => void;
};

function useComposerDrop({ attachPaths, hidden, root, setDragging }: DropInputs) {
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
        if (payload.type === "over") setDragging(inside(payload.position));
        else if (payload.type === "drop") {
          setDragging(false);
          if (inside(payload.position)) attachPaths(payload.paths);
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
