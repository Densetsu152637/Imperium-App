// The session's browser: the page after the agent's latest action, which the user can take over.
// While the user drives, clicks on the page, typing, scrolling, and the address bar act in the
// agent's browser (`session.browser_act`) and the agent's browser tools are refused; *Give back
// to the agent* returns it. While the panel is on screen the active tab also streams to it
// (`session.browser_pane`, pulled a frame at a time). All go through the app's own commands (sessions/browserTakeover.ts):
// the daemon answers them only to the desktop app's process, never to the webview's connection. Each action returns a fresh screenshot, so the page updates on
// interaction too. Each open tab shows in a strip above the page with its own
// latest screenshot; the user can look at any tab, and while driving can open, switch, and close
// tabs (the page the agent's tools work on is the active one).

import { ArrowLeft, ArrowRight, Plus, RotateCw, X } from "lucide-react";
import { type FormEvent, type KeyboardEvent, type MouseEvent, useCallback, useEffect, useId, useRef, useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import type { BrowserAction } from "@imperium/protocol";

import { EmptyState, Notice, useConfirm } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { type TabItem, Tabs, tabPanelProps } from "../components/Tabs";
import { Tooltip } from "../components/Tooltip";
import { type DaemonClient, browserAddress, clickFraction, keyAction, shownTab, type SessionState } from "@imperium/client";
import { withAttachedDaemon } from "../daemon/userCall";
import { actInBrowser, clearBrowsingData, controlBrowser, optOutOfCookies, watchPane } from "../sessions/browserTakeover";
import { CookieImportDialog } from "./CookieImportDialog";

/** How long typed characters are gathered before they are sent as one action. */
const TYPE_DELAY_MS = 200;

const message = (failure: unknown): string => (failure instanceof Error ? failure.message : String(failure));

/** The host of a web page's address, to start an import from; empty for anything else. */
const siteOf = (url: string | undefined): string => {
  try {
    const parsed = new URL(url ?? "");
    return parsed.protocol === "https:" || parsed.protocol === "http:" ? parsed.hostname : "";
  } catch {
    return "";
  }
};

/** The app's own command bridge; outside the desktop app (a plain browser) there is none. */
const appInvoke = (command: string, args: Record<string, unknown>): Promise<unknown> =>
  isTauri() ? withAttachedDaemon(invoke)(command, args) : Promise.reject(new Error("The browser can be taken over only in the desktop app."));

export function BrowserPanel({ session, client }: { session: SessionState | null; client: DaemonClient | null }) {
  const sessionId = session?.summary.session_id ?? null;
  const mirror = session?.browserTabs ?? null;
  const canControl = !!client && client.daemon?.server !== true;
  const driving = canControl && session?.driver === "user";
  // The tab on screen: the one the user chose to look at, or (always, while driving) the active one.
  const [chosen, setChosen] = useState<string | null>(null);
  const shown = shownTab(mirror, driving ? null : chosen);
  const view = (shown ? mirror?.pages[shown] : undefined) ?? session?.browser;
  const tabs = mirror?.tabs ?? [];
  const hasView = Boolean(view);
  // The live picture, only of the active tab and only while this panel is on screen. It is kept
  // with its session and tab, so it is never drawn over another's page.
  const active = mirror?.tabs.find((tab) => tab.active)?.id ?? null;
  const live = canControl && hasView && (shown === null || shown === active);
  const liveKey = `${sessionId}/${active}`;
  const [frame, setFrame] = useState<{ key: string; data: string } | null>(null);
  const [onScreen, setOnScreen] = useState(() => !document.hidden);
  useEffect(() => {
    const changed = () => setOnScreen(!document.hidden);
    document.addEventListener("visibilitychange", changed);
    return () => document.removeEventListener("visibilitychange", changed);
  }, []);
  useEffect(() => {
    setFrame(null);
    if (!live || !onScreen || !sessionId || !isTauri()) return;
    return watchPane(appInvoke, sessionId, (data) => setFrame({ key: liveKey, data }));
  }, [live, onScreen, sessionId, liveKey]);
  const picture = live && frame?.key === liveKey ? frame.data : view?.screenshot;
  const [error, setError] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  // Actions go to the browser one at a time, in the order the user made them.
  const queue = useRef<Promise<void>>(Promise.resolve());
  // From the last answer to the user's own calls; domain names only.
  const [cookies, setCookies] = useState<{ session: string; shared: boolean; sites: string[] } | null>(null);
  // The menu's buttons exist only while it is open: a closed disclosure holds nothing the panel has to fit.
  const [cookiesOpen, setCookiesOpen] = useState(false);
  // The session whose import dialog is open.
  const [importing, setImporting] = useState<string | null>(null);
  const noteCookies = useCallback((id: string, page?: { shared_cookies?: boolean; cookie_sites?: string[] } | null) => {
    if (page) setCookies({ session: id, shared: !!page.shared_cookies, sites: page.cookie_sites ?? [] });
  }, []);
  const typing = useRef({ text: "", timer: 0 });
  const image = useRef<HTMLImageElement | null>(null);
  const [confirmDialog, confirm] = useConfirm();
  const tabsBase = useId();

  const act = useCallback(
    (action: BrowserAction) => {
      if (!canControl || !sessionId) return;
      queue.current = queue.current.then(async () => {
        try {
          noteCookies(sessionId, (await actInBrowser(appInvoke, sessionId, action)).view);
          setError(null);
        } catch (failure) {
          setError(message(failure));
        }
      });
    },
    [canControl, sessionId, noteCookies],
  );

  const flushTyping = useCallback(() => {
    window.clearTimeout(typing.current.timer);
    const text = typing.current.text;
    typing.current.text = "";
    if (text) act({ type: "type", text });
  }, [act]);

  // Wheel scrolling over the page scrolls the page; the listener is not passive so the panel
  // behind it stays put.
  useEffect(() => {
    const target = image.current;
    if (!driving || !target) return;
    let pending = 0;
    let timer = 0;
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      pending += event.deltaY;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        const dy = pending;
        pending = 0;
        act({ type: "scroll", dy });
      }, 80);
    };
    target.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      window.clearTimeout(timer);
      target.removeEventListener("wheel", onWheel);
    };
  }, [driving, act, hasView]);

  // Typing still gathered when the user gives the browser back or switches session is dropped.
  useEffect(
    () => () => {
      window.clearTimeout(typing.current.timer);
      typing.current.text = "";
    },
    [sessionId, driving],
  );

  const control = async (user: boolean) => {
    if (!canControl || !sessionId) return;
    setWorking(true);
    try {
      noteCookies(sessionId, (await controlBrowser(appInvoke, sessionId, user)).view);
      setError(null);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setWorking(false);
    }
  };

  const selectTab = (id: string) => {
    if (driving) {
      flushTyping();
      act({ type: "switch_tab", tab: id });
    } else {
      setChosen(id);
    }
  };

  // While driving, each tab choice is a real `switch_tab` in the agent's browser. The shared Tabs
  // selects on every arrow key, so here the arrows (and Home and End) only move focus; Enter,
  // Space or a click choose. Caught before Tabs sees the key.
  const moveTabFocus = (event: KeyboardEvent<HTMLElement>) => {
    const target = event.target as HTMLElement;
    if (target.getAttribute("role") !== "tab") return;
    const tabs = [...event.currentTarget.querySelectorAll<HTMLElement>('[role="tab"]:not(:disabled)')];
    const from = tabs.indexOf(target);
    const last = tabs.length - 1;
    const next =
      event.key === "ArrowRight" ? (from + 1) % tabs.length
      : event.key === "ArrowLeft" ? (from - 1 + tabs.length) % tabs.length
      : event.key === "Home" ? 0
      : event.key === "End" ? last
      : -1;
    if (next < 0 || from < 0) return;
    event.preventDefault();
    event.stopPropagation();
    tabs[next]?.focus();
  };

  const click = (event: MouseEvent<HTMLImageElement>) => {
    const target = clickFraction(event.currentTarget.getBoundingClientRect(), event.clientX, event.clientY);
    if (!target) return;
    flushTyping();
    act({ type: "click", ...target });
    event.currentTarget.closest<HTMLElement>(".browser-page")?.focus();
  };

  // While the agent drives, a click on its page takes the browser over. The click itself is not
  // passed on: the picture may be older than the page. Focus moves into the page.
  const takeOverByClick = (event: MouseEvent<HTMLImageElement>) => {
    if (working) return;
    const page = event.currentTarget.closest<HTMLElement>(".browser-page");
    void control(true).then(() => page?.focus());
  };

  const press = (event: KeyboardEvent<HTMLElement>) => {
    // Tab and Escape stay with the app, so the keyboard is never trapped in the page.
    if (event.key === "Tab" || event.key === "Escape") return;
    const action = keyAction(event);
    if (!action) return;
    event.preventDefault();
    if (action.type === "type") {
      typing.current.text += action.text;
      window.clearTimeout(typing.current.timer);
      typing.current.timer = window.setTimeout(flushTyping, TYPE_DELAY_MS);
    } else {
      flushTyping();
      act({ type: "key", key: action.key });
    }
  };

  const go = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const field = event.currentTarget.elements.namedItem("address");
    const url = browserAddress(field instanceof HTMLInputElement ? field.value : "");
    if (!url) {
      setError("Enter an http or https address.");
      return;
    }
    act({ type: "navigate", url });
  };

  if (!session || !client) {
    return <EmptyState className="compact" title="No browser yet" body="The browser appears here when an agent opens a page." />;
  }

  // The shared tabs; the agent's active tab carries a dot after its title.
  const tabItems: TabItem[] = tabs.map((tab) => ({
    id: tab.id,
    // A titled tab keeps its address in a tooltip; the agent's active tab is marked by the badge.
    label:
      tab.title && tab.url ? (
        <Tooltip text={tab.url}>
          <span>{tab.title}</span>
        </Tooltip>
      ) : (
        <span>{tab.title || tab.url || "New tab"}</span>
      ),
    badge: tab.active ? (
      <span role="img" aria-label="the agent's active tab">
        ●
      </span>
    ) : undefined,
  }));
  const shownInfo = tabs.find((tab) => tab.id === shown);

  const page = view ? (
    <img
      ref={image}
      className={driving ? "driving" : undefined}
      src={`data:image/jpeg;base64,${picture}`}
      alt={`Screenshot of ${view.title || view.url}`}
      onClick={driving ? click : canControl ? takeOverByClick : undefined}
      draggable={false}
    />
  ) : null;

  return (
    <div className="browser">
      {confirmDialog}
      {canControl && sessionId && importing === sessionId && (
        <CookieImportDialog
          sessionId={sessionId}
          invoke={appInvoke}
          site={siteOf(view?.url)}
          onImported={() => setCookies(null)}
          onClose={() => setImporting(null)}
        />
      )}
      <div className="browser-bar">
        {driving ? (
          <>
            <span className="browser-nav">
              <IconButton icon={ArrowLeft} label="Back" onClick={() => act({ type: "back" })} />
              <IconButton icon={ArrowRight} label="Forward" onClick={() => act({ type: "forward" })} />
              <IconButton icon={RotateCw} label="Reload" onClick={() => act({ type: "reload" })} />
            </span>
            <form className="browser-address" onSubmit={go}>
              <input
                className="field"
                key={view?.url ?? ""}
                name="address"
                type="text"
                defaultValue={view?.url ?? ""}
                aria-label="Browser address"
                spellCheck={false}
              />
            </form>
            <button className="ghost small browser-give" onClick={() => void control(false)} disabled={working}>
              {working ? "Giving back…" : "Give back to agent"}
            </button>
          </>
        ) : (
          <>
            <span className="muted browser-who">{view ? "The agent drives." : "No page yet."}</span>
            {canControl && (
              <button className="ghost small" onClick={() => void control(true)} disabled={working}>
                {working ? "Taking over…" : "Take over"}
              </button>
            )}
          </>
        )}
        {canControl && sessionId && (
          <details className="browser-cookies" onToggle={(event) => setCookiesOpen(event.currentTarget.open)}>
            <summary>
              {cookies?.session === sessionId ? `${cookies.sites.length} site${cookies.sites.length === 1 ? "" : "s"} with cookies` : "Cookies"}
            </summary>
            {cookiesOpen && (
              <>
                {cookies?.session === sessionId && (
                  <ul>
                    {cookies.sites.map((site) => (
                      <li key={site}>{site}</li>
                    ))}
                  </ul>
                )}
                <button className="ghost small" onClick={() => setImporting(sessionId)}>
                  Import from another browser…
                </button>
                <button
                  className="ghost small"
                  onClick={() => void optOutOfCookies(appInvoke, sessionId).then(() => setCookies(null), (failure) => setError(message(failure)))}
                >
                  Stop using saved sign-ins in this session
                </button>
                <button
                  className="ghost small"
                  onClick={() => {
                    void confirm({ title: "Clear browsing data", body: "Delete all saved browser sign-ins and site data?", confirmLabel: "Delete", tone: "danger" }).then((yes) => {
                      if (yes) void clearBrowsingData(appInvoke).then(() => setCookies(null), (failure) => setError(message(failure)));
                    });
                  }}
                >
                  Clear browsing data
                </button>
              </>
            )}
          </details>
        )}
      </div>
      {tabs.length > 0 && (
        <div className="browser-tabs" onKeyDownCapture={driving ? moveTabFocus : undefined}>
          <Tabs
            className="browser-tab-list"
            items={tabItems}
            value={shown ?? ""}
            onChange={selectTab}
            label="Browser tabs"
            idBase={tabsBase}
          />
          {driving && (
            <span className="browser-tab-tools">
              {tabs.length > 1 && shownInfo && (
                <IconButton
                  icon={X}
                  label={`Close ${shownInfo.title || shownInfo.url || "tab"}`}
                  tooltip="Close tab"
                  onClick={() => act({ type: "close_tab", tab: shownInfo.id })}
                />
              )}
              <IconButton icon={Plus} label="New tab" onClick={() => act({ type: "new_tab" })} />
            </span>
          )}
        </div>
      )}
      {driving && (
        <Notice tone="info">You are driving. The agent's browser tools are unavailable until you give the browser back.</Notice>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {view ? (
        <figure className="browser-view" {...(shown && tabs.length > 0 ? { ...tabPanelProps(tabsBase, shown), tabIndex: -1 } : {})}>
          <figcaption>
            <strong>{view.title || "Untitled"}</strong> <span className="muted">{view.url}</span>
          </figcaption>
          <div className="browser-page" tabIndex={driving ? 0 : -1} onKeyDown={driving ? press : undefined}>
            {page && !driving && canControl ? <Tooltip text="Click to take over">{page}</Tooltip> : page}
          </div>
        </figure>
      ) : (
        <EmptyState
          className="compact"
          title="No page open"
          body="The browser appears here when an agent opens a page, or take it over to open one."
        />
      )}
    </div>
  );
}
