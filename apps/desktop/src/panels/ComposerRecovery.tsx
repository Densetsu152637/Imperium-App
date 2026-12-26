import { Notice } from "@imperium/ui";

import { isEmptyDraft, type ComposerDraft } from "./composerSend";

type Props = { count: number; draft: ComposerDraft; onRestore: () => void };

export function ComposerRecovery({ count, draft, onRestore }: Props) {
  if (count === 0) return null;
  const canRestore = isEmptyDraft(draft);
  return (
    <Notice
      tone="warn"
      title={count === 1 ? "Failed draft saved" : `${count} failed drafts saved`}
      action={
        <button className="small" type="button" disabled={!canRestore} onClick={onRestore}>
          Restore failed draft
        </button>
      }
    >
      {!canRestore && "Send or clear your current draft to restore the failed draft."}
    </Notice>
  );
}
