// Settings → Web and search: the provider choice, the rows of the providers in use, the fallback
// order, and everything else under Advanced.

import { ArrowDown, ArrowUp, X } from "lucide-react";
import { Fragment, useEffect, useRef } from "react";
import type { ConfigEntry } from "@imperium/protocol";

import { Row, RowNote } from "../../components/SettingsRow";
import { Select } from "../../components/Select";
import { BrowserSitesCard } from "../BrowserSitesCard";
import { optionLabel } from "../configOptions";
import { LocalSearchCard } from "../LocalSearchCard";
import { FALLBACK_PROVIDERS, SHARED_KEY, fallbacksOf, isProviderKey, visibleSearchRows, type SearchRow } from "../searchProviders";
import { paneEntries } from "../sections";
import { ServerReadOnly } from "../ServerReadOnly";
import { serverRefusesSetting } from "../userOnlySettings";
import { configGate, useSettingsPage, type SettingsPageContextValue } from "./context";

const providerName = (provider: string) => optionLabel("web.search", provider);

/** The rows that stay on the page itself besides the providers' own. */
const MAIN = ["web.enabled", "web.search", "web.search_fallback", "web.browser"];

export function WebPage({ id }: { id: string }) {
  const context = useSettingsPage();
  const gate = configGate(context);
  if (gate) return gate;
  const client = context.client!;
  const all = context.config!.entries;
  const entries = paneEntries(all, id);
  const byKey = new Map(entries.map((entry) => [entry.key, entry]));
  // The card is read again when a setting it shows changes.
  const search = all.filter((entry) => /^web\.(search|search_fallback|local\..+)$/.test(entry.key));
  const readOnly = (key: string) => context.onServer && serverRefusesSetting(key);
  const main = (key: string) => {
    const entry = byKey.get(key);
    return entry ? context.configRows([entry]) : null;
  };
  const rows = visibleSearchRows(entries);
  const unused = rows.filter((row) => !row.inUse);
  const providerRow = (row: SearchRow) => (
    <ProviderRow key={row.key} row={row} entry={byKey.get(row.key)!} context={context} readOnly={readOnly(row.key)} />
  );
  // The shared key is here while it is empty, so it can still be given one.
  const advanced = entries.filter((entry) => !MAIN.includes(entry.key) && !isProviderKey(entry.key) && !rows.some((row) => row.key === entry.key));
  const fallback = byKey.get("web.search_fallback");
  return (
    <>
      {entries.some((entry) => readOnly(entry.key)) && <ServerReadOnly />}
      <LocalSearchCard client={client} settings={JSON.stringify(search.map((entry) => entry.value))} />
      {main("web.enabled")}
      {main("web.search")}
      {rows.filter((row) => row.inUse).map(providerRow)}
      {fallback && <Fallbacks entry={fallback} chosen={String(byKey.get("web.search")?.value ?? "")} readOnly={readOnly(fallback.key)} onSet={context.setConfigValue} />}
      {unused.length > 0 && (
        <section className="settings-section" aria-label="Keys not in use">
          <h3 className="settings-subhead">Keys not in use</h3>
          {unused.map(providerRow)}
        </section>
      )}
      {main("web.browser")}
      {advanced.length > 0 && (
        <details className="settings-section">
          <summary>Advanced</summary>
          {context.configRows(advanced)}
        </details>
      )}
      <BrowserSitesCard client={client} />
    </>
  );
}

/** A provider's key or address; once it has a value, says whose it is and offers to remove it. */
function ProviderRow({ row, entry, context, readOnly }: { row: SearchRow; entry: ConfigEntry; context: SettingsPageContextValue; readOnly: boolean }) {
  const whose = row.key === SHARED_KEY ? "Shared by Brave, Tavily, Kagi and Exa" : `For ${providerName(row.provider!)}`;
  return (
    <Fragment>
      {context.configRows([entry])}
      {row.set && (
        <RowNote>
          <p className="muted">
            {whose}
            {row.inUse ? "." : ", not in use now."}
          </p>
          {entry.source === "user" && !readOnly && (
            <button type="button" className="ghost small" aria-label={`Remove ${entry.label}`} onClick={() => void context.setConfigValue(entry.key, null)}>
              Remove
            </button>
          )}
        </RowNote>
      )}
    </Fragment>
  );
}

/** `web.search_fallback` as an ordered list: each provider can be moved or removed, more added. */
function Fallbacks({ entry, chosen, readOnly, onSet }: { entry: ConfigEntry; chosen: string; readOnly: boolean; onSet: (key: string, value: unknown) => Promise<void> }) {
  const list = fallbacksOf([entry]);
  const options = FALLBACK_PROVIDERS.filter((provider) => provider !== chosen && !list.includes(provider));
  const root = useRef<HTMLDivElement>(null);
  // Which control takes the focus once a change is saved: a moved or removed item drops it.
  const wanted = useRef<string[]>([]);
  const order = list.join();
  useEffect(() => {
    for (const name of wanted.current) {
      const control = root.current?.querySelector<HTMLButtonElement>(`button[aria-label="${name}"]:not(:disabled)`);
      if (control) {
        control.focus();
        break;
      }
    }
    wanted.current = [];
  }, [order]);
  const save = (next: string[], focus: string[]) => {
    wanted.current = focus;
    void onSet(entry.key, next);
  };
  const move = (from: number, step: -1 | 1) => {
    const next = [...list];
    [next[from], next[from + step]] = [next[from + step], next[from]];
    const name = providerName(list[from]);
    const [same, other] = step < 0 ? ["earlier", "later"] : ["later", "earlier"];
    save(next, [`Move ${name} ${same}`, `Move ${name} ${other}`]);
  };
  const remove = (index: number) => {
    const next = list.filter((_, at) => at !== index);
    const neighbour = next[Math.min(index, next.length - 1)];
    save(next, [...(neighbour ? [`Remove fallback ${providerName(neighbour)}`] : []), "Add a fallback"]);
  };
  const badge = entry.source === "user" && !readOnly && (
    <button type="button" className="ghost reset-link" onClick={() => save([], ["Add a fallback"])} aria-label={`Reset ${entry.label} to its default`}>
      Reset
    </button>
  );
  return (
    <Row label={entry.label} description={entry.description} badge={badge} controlPlacement="below">
      <div ref={root}>
        {list.length > 0 && (
          <ol className="chips" aria-label={entry.label}>
            {list.map((provider, index) => {
              const name = providerName(provider);
              return (
                <li key={provider}>
                  <span>{name}</span>
                  <button type="button" className="ghost small" aria-label={`Move ${name} earlier`} disabled={readOnly || index === 0} onClick={() => move(index, -1)}>
                    <ArrowUp aria-hidden="true" />
                  </button>
                  <button type="button" className="ghost small" aria-label={`Move ${name} later`} disabled={readOnly || index === list.length - 1} onClick={() => move(index, 1)}>
                    <ArrowDown aria-hidden="true" />
                  </button>
                  <button type="button" className="ghost small" aria-label={`Remove fallback ${name}`} disabled={readOnly} onClick={() => remove(index)}>
                    <X aria-hidden="true" />
                  </button>
                </li>
              );
            })}
          </ol>
        )}
        {options.length > 0 && (
          <Select
            value=""
            options={options.map((provider) => ({ value: provider, label: providerName(provider) }))}
            onChange={(provider) => save([...list, provider], [`Remove fallback ${providerName(provider)}`])}
            disabled={readOnly}
            placeholder="Add a fallback"
            aria-label="Add a fallback"
          />
        )}
      </div>
    </Row>
  );
}
