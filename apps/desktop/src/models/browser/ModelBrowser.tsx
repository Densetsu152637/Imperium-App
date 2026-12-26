// The model browser: find a model on the Hugging Face Hub and download it. A large sheet in two
// columns, laid out like a desktop model-search window: on the left the search box, a compact filter
// row (format, task, sort) and the results as cards (name, owner, a line about it, parameters,
// downloads, likes, last change), "Recommended for this machine" while the search box is empty; on
// the right the selected repository: its name, owner, chips and Hugging Face link, a split
// *Download* control whose menu lists every quantisation with its size and whether it fits this
// machine, a memory strip (weights, KV cache at the chosen context and cache type, runtime, total)
// with the context slider and the KV cache type, and the model card filling the rest. While a
// quantisation downloads its button is a progress bar with Cancel; once done it offers Local models.
// While local models are off it says so and offers to turn them on; nothing downloads until they are.
//
// Hub text (names, tags, the card) is untrusted: it is shown as text, and the card as Markdown
// without HTML, images or live links. The rules live in browserModel.ts (test/modelBrowser.test.ts);
// the effects and list keys in browserHooks.ts, the columns in BrowserPanes.tsx.

import { useId, useMemo, useRef, useState } from "react";
import type { LocalModelListResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Dialog } from "../../components/Dialog";
import { callGated, wideningCaller } from "../../daemon/userCall";
import { setLocalEnabled } from "../localModels";
import { DEFAULT_FILTERS, browserApi, downloadBlock, isSearch, recommendationItems, searchItems, type Filters, type ListItem } from "./browserModel";
import { useDownloadJobs, useHubSearch, useListNavigation, useRecommendations } from "./browserHooks";
import { message } from "./browserShared";
import { DetailPane, ResultsPane } from "./BrowserPanes";
import "./modelBrowser.css";

/** The model browser sheet. */
export function ModelBrowser({
  client,
  listing,
  onClose,
  onLocalChanged,
  onOpenLocalModels,
}: {
  client: DaemonClient | null;
  /** The local models listing: the hardware the fit is worked out for, and the global switch. */
  listing: LocalModelListResult | null;
  onClose: () => void;
  /** Called when local models were turned on or a download finished, to refresh the listings. */
  onLocalChanged: () => void;
  /** Opens the model dialog's Local models page (after a download is done). */
  onOpenLocalModels?: () => void;
}) {
  const api = useMemo(() => (client ? browserApi((method, params) =>
    method === "models.download" ? callGated(client, method, params) : client.call(method, params),
  ) : null), [client]);
  const [filters, setFilters] = useState<Filters>(DEFAULT_FILTERS);
  const [error, setError] = useState<string | null>(null);
  /** Failed downloads the user dismissed. */
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(new Set());
  const changed = useRef(onLocalChanged);
  changed.current = onLocalChanged;
  const listId = useId();
  const searching = isSearch(filters);

  const recommended = useRecommendations(api, setError);
  const { results, loading } = useHubSearch(api, filters, searching, setError);
  const [jobs, setJobs] = useDownloadJobs(api, client, changed);

  const recommendations = useMemo(() => recommended?.recommendations ?? [], [recommended]);
  const items: ListItem[] = useMemo(
    () => (searching ? searchItems(results ?? [], recommendations) : recommendationItems(recommendations)),
    [searching, results, recommendations],
  );
  const nav = useListNavigation(items);

  const set = (patch: Partial<Filters>) => setFilters((current) => ({ ...current, ...patch }));
  const blocked = downloadBlock(listing);

  const enable = async () => {
    if (!client) return;
    try {
      // `models.local.enabled` is the user's own setting.
      await setLocalEnabled((method, params) => wideningCaller(client).call(method, params), true);
      changed.current();
    } catch (failure) {
      setError(message(failure));
    }
  };

  return (
    <Dialog label="Model browser" title="Model browser" bare className="model-browser-window" onClose={onClose}>
      <div className="model-browser">
        <ResultsPane
          listId={listId}
          filters={filters}
          onFilters={set}
          searching={searching}
          loading={loading}
          results={results}
          recommended={recommended}
          connected={client !== null}
          items={items}
          nav={nav}
        />
        <DetailPane
          api={api}
          connected={client !== null}
          blocked={blocked}
          onEnable={() => void enable()}
          error={error}
          onError={setError}
          searching={searching}
          selected={nav.selected}
          results={results}
          listing={listing}
          recommended={recommended}
          recommendations={recommendations}
          jobs={jobs}
          onJobs={setJobs}
          dismissed={dismissed}
          onDismissed={setDismissed}
          onOpenLocalModels={onOpenLocalModels}
        />
      </div>
    </Dialog>
  );
}
