// The Plugins window's state, its first loads and the runner every action goes through. The actions
// themselves are in pluginsActions.ts; the views in PluginsBody.tsx.

import { useEffect, useId, useMemo, useRef, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { MarketplaceInfo, PluginsBrowseResult, PluginsListResult, SkillInfo } from "@imperium/protocol";

import { userCaller } from "../daemon/userCall";
import type { Scope } from "./InstalledView";
import { EMPTY_DRAFT, message, newestClaim, pluginsApi, reload, runningActions, type Draft, type Offers, type Reloaded } from "./model";
import type { ApproveAction, Told, TrustData } from "./trust";

/** The window's tabs. */
export type PluginsTab = "installed" | "browse" | "marketplaces";

/** The trust view's subject: what is being approved, installed or updated, and what it runs once read. */
export type TrustState = { action: ApproveAction; id: string; name: string; kind?: "skill"; data: TrustData | null };

/** What the last install, approval, update or uninstall did; an uninstall also carries the change to undo. */
export type ToldState = Told & { undo?: number };

/** The window's state: what the daemon said, what the user is doing, and the refs the views share. */
export function usePluginsState(client: DaemonClient | null, environment: string | null, initialTab: PluginsTab) {
  const [tab, setTab] = useState<PluginsTab>(initialTab);
  const [detail, setDetail] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<string | null>(null);
  const [marketplace, setMarketplace] = useState<string | null>(null);
  const [marketplaces, setMarketplaces] = useState<MarketplaceInfo[] | null>(null);
  const [browse, setBrowse] = useState<PluginsBrowseResult | null>(null);
  const [installed, setInstalled] = useState<PluginsListResult | null>(null);
  /** Skills an agent installed that await the user's approval. */
  const [skills, setSkills] = useState<SkillInfo[]>([]);
  const [offers, setOffers] = useState<Offers | null>(null);
  const [changed, setChanged] = useState<ReadonlySet<string>>(new Set());
  const [notes, setNotes] = useState<string[]>([]);
  const [draft, setDraft] = useState<Draft>(EMPTY_DRAFT);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [told, setTold] = useState<ToldState | null>(null);
  const [scope, setScope] = useState<Scope>(environment ? "environment" : "user");
  const [trust, setTrust] = useState<TrustState | null>(null);
  /** Set when the app or daemon says this platform cannot approve at all. */
  const [blocked, setBlocked] = useState<string | null>(null);
  const idBase = useId();
  const bodyRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  /** The card to give focus back to when the detail closes. */
  const returnTo = useRef<string | null>(null);
  /** Bumped whenever the connection or environment changes, so an answer to an older request is dropped. */
  const generation = useRef(0);
  // Claimed before each request for the installed list: only the newest request's answer is shown.
  const [claimList] = useState(newestClaim);
  const [running] = useState(runningActions);
  const api = useMemo(() => (client ? pluginsApi(client, environment, userCaller) : null), [client, environment]);
  const scopeEnv = (value: Scope) => (value === "environment" ? environment : null);
  return {
    environment, tab, setTab, detail, setDetail, query, setQuery, category, setCategory, marketplace, setMarketplace,
    marketplaces, setMarketplaces, browse, setBrowse, installed, setInstalled, skills, setSkills, offers, setOffers,
    changed, setChanged, notes, setNotes, draft, setDraft, busy, setBusy, error, setError, told, setTold, scope,
    setScope, trust, setTrust, blocked, setBlocked, idBase, bodyRef, searchRef, returnTo, generation, claimList, running, api, scopeEnv,
  };
}

/** The window's state. */
export type PluginsState = ReturnType<typeof usePluginsState>;

/** Where focus and scroll go: the search box once, the top on a new view, the opening card on closing a detail. */
export function usePluginsFocus(state: PluginsState, focusSearch = true): void {
  // The refs are read off the state here, not the parameter, so writing `.current` is not a parameter write.
  const { tab, detail, searchRef, bodyRef, returnTo } = state;
  // The search box takes focus once, when the window opens (not on every tab change).
  useEffect(() => {
    if (focusSearch && tab !== "marketplaces") searchRef.current?.focus();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    bodyRef.current?.closest(".dialog-body")?.scrollTo({ top: 0 });
  }, [tab, detail]);

  // Closing the detail gives focus back to the card that opened it.
  useEffect(() => {
    if (detail !== null || !returnTo.current) return;
    const id = returnTo.current;
    returnTo.current = null;
    bodyRef.current?.querySelector<HTMLElement>(`[data-plugin-id="${CSS.escape(id)}"]`)?.focus();
  }, [detail]);
}

/** Runs actions and re-reads what they changed, dropping any answer that arrives for an older connection. */
export function usePluginsRunner(s: PluginsState) {
  const { api, generation, claimList, running, scope, scopeEnv, setInstalled, setSkills, setError, setBusy, setMarketplaces, setBrowse } = s;
  const applyReloaded = (data: Reloaded) => {
    setMarketplaces(data.marketplaces);
    setBrowse(data.browse);
    if (data.browseError) setError(data.browseError);
  };

  /** Reads the installed list and the listings again after something changed them. */
  const reloadAfter = async (value: Scope = scope) => {
    const token = generation.current;
    const newest = claimList();
    try {
      const [list, data] = await Promise.all([api!.installed(scopeEnv(value)), reload(api!)]);
      if (generation.current !== token) return;
      if (newest()) setInstalled(list);
      // The skills awaiting approval load on their own, so a slow listing never holds up the rest.
      void api!.withheldSkills().then(
        (held) => generation.current === token && setSkills(held),
        () => undefined,
      );
      applyReloaded(data);
    } catch (failure) {
      if (generation.current === token) setError(message(failure));
    }
  };

  /** Runs one action; its result is applied only if the connection and environment are still the same. */
  const act = async <T,>(what: string, run: () => Promise<T>, apply: (value: T) => void): Promise<boolean> => {
    const token = generation.current;
    const action = running.start(what);
    setBusy(action.busy);
    setError(null);
    try {
      const value = await run();
      if (generation.current === token) apply(value);
      return true;
    } catch (failure) {
      if (generation.current === token) setError(message(failure));
      return false;
    } finally {
      // Another action may still be running: its controls stay disabled until it ends too.
      setBusy(action.finish());
    }
  };
  return { act, reloadAfter, applyReloaded };
}

/** The runner every action is given. */
export type PluginsRunner = ReturnType<typeof usePluginsRunner>;

/** Each part loads on its own, so a failure in one leaves the others usable (and ends its spinner). */
export function usePluginsLoad(state: PluginsState): void {
  const { api, generation, claimList, setInstalled, setOffers, setError, setMarketplaces, setBrowse, setSkills } = state;
  useEffect(() => {
    if (!api) return;
    const token = ++generation.current;
    const live = () => generation.current === token;
    setInstalled(null);
    setOffers(null);
    const failed = (failure: unknown) => {
      if (live()) setError(message(failure));
    };
    api.marketplaces().then(
      (list) => live() && setMarketplaces(list),
      (failure: unknown) => {
        if (live()) setMarketplaces([]);
        failed(failure);
      },
    );
    api.browse().then(
      (result) => live() && setBrowse(result),
      (failure: unknown) => {
        if (live()) setBrowse({ plugins: [], problems: [] });
        failed(failure);
      },
    );
    const newest = claimList();
    api.installed().then(
      (result) => live() && newest() && setInstalled(result),
      (failure: unknown) => {
        if (live() && newest()) setInstalled({ plugins: [], problems: [] });
        failed(failure);
      },
    );
    api.withheldSkills().then((held) => live() && setSkills(held), () => undefined);
    api.suggestions().then((result) => live() && setOffers(result), failed);
    return () => {
      generation.current++;
    };
  }, [api]);
}
