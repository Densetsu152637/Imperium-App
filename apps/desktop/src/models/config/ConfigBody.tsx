// The model configuration dialog's page: the Local models page, or the form of the selected model.

import type { ReactNode } from "react";
import type { DaemonClient } from "@imperium/client";
import type { LocalModelListResult } from "@imperium/protocol";

import { EmptyState } from "@imperium/ui";
import { LoadingState } from "../../components/LoadingState";
import { EMPTY_LOCAL, EMPTY_TABLE, localDraft, tableDraft } from "../modelConfigDrafts";
import { LocalForm } from "../LocalForm";
import { TableForm } from "../TableForm";
import { LocalOverview } from "../local/LocalOverview";
import { localSpecOf, type Availability, type ConfigState, type Edits, type Selection } from "./configState";

/** What the page needs from the dialog. */
export interface ConfigBodyProps {
  client: DaemonClient | null;
  s: ConfigState;
  sel: Selection;
  avail: Availability;
  edits: Edits;
  /** Whether the selected local model's form is waiting on a fresh dry run. */
  updating: boolean;
  /** The choice shown with the switch of the default model when it is being switched off. */
  defaultChoice: (spec: string) => ReactNode;
  listing: LocalModelListResult | null;
  localChanged: () => void;
  onListing?: (listing: LocalModelListResult) => void;
  onOpenBrowser?: () => void;
}

/** The page of the dialog: the overview, a loading state, or the selected model's form. */
export function ConfigBody(props: ConfigBodyProps) {
  const { s, sel, avail, edits, updating, defaultChoice } = props;
  const { client, listing, localChanged, onListing, onOpenBrowser } = props;
  const { config, error, localDrafts, tableDrafts, preview, previewError, setLocalDrafts, setTableDrafts, setTab, setSelected, setLocalSwitches, loadConfig } = s;
  const { overview, selectedLocal, selectedTable } = sel;
  return (
    <>
      {overview && (
        <LocalOverview
          listing={listing}
          client={client}
          onRefresh={localChanged}
          onListing={
            onListing &&
            ((next) => {
              onListing(next);
              loadConfig();
            })
          }
          onConfigure={(id) => {
            setTab("local");
            setSelected(id);
          }}
          onOpenBrowser={onOpenBrowser}
          onModelSwitched={(spec) =>
            // Saved from the page: an unsaved switch of the same model in this dialog is out of date.
            setLocalSwitches(({ [spec]: _saved, ...rest }) => rest)
          }
        />
      )}
      {!overview && !config && !error && <LoadingState />}
      {!overview && config && !selectedLocal && !selectedTable && <EmptyState title="No models to configure" />}
      {selectedLocal && config && (
        <LocalForm
          model={selectedLocal}
          draftChoices={config.local.filter((m) => m.runtime === "llamacpp" && m.id !== selectedLocal.id).map((m) => m.id)}
          draft={localDrafts[selectedLocal.id] ?? localDraft(selectedLocal.saved)}
          defaults={config.defaults}
          cacheTypes={config.cache_types}
          preview={preview}
          previewError={previewError}
          updating={updating}
          server={client?.daemon?.server === true}
          on={!avail.off.has(localSpecOf(selectedLocal))}
          onSwitch={(on) => edits.switchLocal(selectedLocal, on)}
          defaultChoice={defaultChoice(localSpecOf(selectedLocal))}
          onChange={(patch) => edits.setLocal(selectedLocal, patch)}
          onResetAll={() => {
            setLocalDrafts((all) => ({ ...all, [selectedLocal.id]: EMPTY_LOCAL }));
          }}
        />
      )}
      {selectedTable && config && (
        <TableForm
          row={selectedTable}
          draft={tableDrafts[selectedTable.id] ?? tableDraft(selectedTable.saved)}
          local={config.local}
          previewError={previewError}
          modelOff={(config.disabled ?? []).includes(selectedTable.spec)}
          on={!(config.disabled ?? []).includes(selectedTable.spec) && (tableDrafts[selectedTable.id]?.enabled ?? selectedTable.effective.enabled)}
          defaultChoice={defaultChoice(selectedTable.spec)}
          onChange={(patch) => edits.setTable(selectedTable, patch)}
          onResetAll={() => setTableDrafts((all) => ({ ...all, [selectedTable.id]: EMPTY_TABLE }))}
        />
      )}
    </>
  );
}
