// The environment window's Danger zone.

import { Trash } from "lucide-react";
import { useEffect, useState } from "react";

import type { EnvironmentDeletePreviewResult, EnvironmentInfo } from "@imperium/protocol";

import { Notice } from "@imperium/ui";
import { OwnedItems, deleteChoices } from "./OwnedItems";
import type { WindowActions } from "./windowActions";
import type { WindowState } from "./windowState";

/** The Danger zone: delete the environment, after asking. */
export function DangerSection({ w, a, environment }: { w: WindowState; a: WindowActions; environment: EnvironmentInfo }) {
  const { deleting, setDeleting, busy, disabled } = w;
  const { remove, previewDelete } = a;
  const [preview, setPreview] = useState<EnvironmentDeletePreviewResult | null>(null);
  const [flipped, setFlipped] = useState<ReadonlySet<string>>(new Set());
  useEffect(() => {
    setPreview(null);
    setFlipped(new Set());
    if (!deleting) return;
    let current = true;
    void previewDelete().then((result) => {
      if (current) setPreview(result);
    });
    return () => {
      current = false;
    };
    // Loaded once each time the confirmation opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deleting, environment.id]);
  const flip = (path: string) =>
    setFlipped((old) => {
      const next = new Set(old);
      if (!next.delete(path)) next.add(path);
      return next;
    });
  const confirm = () => {
    if (preview) void remove({ preview: preview.digest, ...deleteChoices(preview.items ?? [], flipped) });
  };
  return (
    <div className="environment-section">
      <Notice
        tone="danger"
        title={deleting ? `Delete ${environment.name}?` : "Delete environment"}
        action={
          deleting ? (
            <span className="environment-notice-actions" role="group" aria-label="Confirm delete">
              <button type="button" className="danger" onClick={confirm} disabled={busy || !preview}>
                Delete
              </button>
              <button type="button" onClick={() => setDeleting(false)} autoFocus>
                Keep
              </button>
            </span>
          ) : (
            <button
              type="button"
              className="danger"
              onClick={() => setDeleting(true)}
              disabled={disabled}
              aria-label="Delete environment"
              title="Delete environment (your folders are untouched)"
            >
              <Trash aria-hidden="true" /> Delete…
            </button>
          )
        }
      >
        Removes the environment and its settings. Its folders on disk are untouched. Worktrees made for its sessions are
        removed unless they hold work.
        {deleting && preview && <OwnedItems items={preview.items ?? []} flipped={flipped} onFlip={flip} />}
      </Notice>
    </div>
  );
}
