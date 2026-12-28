// Settings → Web and search: which key and address rows the page shows. Only the providers in use
// (the chosen one and the fallbacks) show their row; a value the user has set stays visible.

/** The providers that need a setting of their own, and its key. */
const PROVIDER_KEYS: Readonly<Record<string, string>> = {
  searxng: "web.searxng_url",
  brave: "web.brave_key",
  tavily: "web.tavily_key",
  kagi: "web.kagi_key",
  exa: "web.exa_key",
};

/** The old key Brave, Tavily, Kagi and Exa share; a provider's own key wins over it. */
export const SHARED_KEY = "web.api_key";
const SHARE_IT: readonly string[] = ["brave", "tavily", "kagi", "exa"];

/** Every provider a fallback may name. */
export const FALLBACK_PROVIDERS: readonly string[] = ["local", "searxng", "brave", "tavily", "kagi", "exa"];

type Setting = { key: string; value: unknown };

export type SearchRow = {
  key: string;
  /** The provider the row belongs to; null for the shared key. */
  provider: string | null;
  inUse: boolean;
  /** Whether the user, or what overrides them, has given it a value. */
  set: boolean;
};

/** The fallback list of `web.search_fallback`, in its order. */
export function fallbacksOf(entries: readonly Setting[]): string[] {
  const value = entries.find((entry) => entry.key === "web.search_fallback")?.value;
  return Array.isArray(value) ? value.map(String) : [];
}

/** The chosen provider and its fallbacks, each once. */
export function providersInUse(entries: readonly Setting[]): string[] {
  const chosen = entries.find((entry) => entry.key === "web.search")?.value;
  return [...new Set([...(typeof chosen === "string" ? [chosen] : []), ...fallbacksOf(entries)])];
}

/**
 * The key and address rows to show: those of the providers in use, in that order, then those that
 * have a value although their provider is not in use. Only rows the daemon lists.
 */
export function visibleSearchRows(entries: readonly Setting[]): SearchRow[] {
  const listed = new Map(entries.map((entry) => [entry.key, entry]));
  const isSet = (key: string) => {
    const value = listed.get(key)?.value;
    return typeof value === "string" && value !== "";
  };
  const used = providersInUse(entries);
  const rows: SearchRow[] = Object.entries(PROVIDER_KEYS).map(([provider, key]) => ({ key, provider, inUse: used.includes(provider), set: isSet(key) }));
  if (isSet(SHARED_KEY)) rows.push({ key: SHARED_KEY, provider: null, inUse: used.some((provider) => SHARE_IT.includes(provider)), set: true });
  const rank = (row: SearchRow) => (row.inUse ? (row.provider === null ? used.length : used.indexOf(row.provider)) : used.length + 1);
  return rows.filter((row) => listed.has(row.key) && (row.inUse || row.set)).sort((a, b) => rank(a) - rank(b));
}

/** Whether `key` is a provider's own row, which the page shows only through `visibleSearchRows`. */
export function isProviderKey(key: string): boolean {
  return Object.values(PROVIDER_KEYS).includes(key);
}
