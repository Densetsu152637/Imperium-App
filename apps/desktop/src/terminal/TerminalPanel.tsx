// The Terminal panel: the shells of the open session, one tab each, drawn by xterm.js. The daemon
// owns the shells and the app's native side relays them (attach.ts, keys.ts), so a view that goes
// away (another tab or session, a reload) attaches again and replays what the shell printed.
//
// Escape sequences are handled by what the emulator is given, not by filtering the bytes (D9): no
// clipboard add-on (OSC 52 does nothing), no image add-on, every window report off, and links only
// through `classifyLink` and a confirmation (links.ts).

import "@xterm/xterm/css/xterm.css";
import "./terminal.css";

import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { Terminal, type IBufferRange, type ITheme } from "@xterm/xterm";
import { isTauri } from "@tauri-apps/api/core";
import { Bell, Plus, SquareTerminal, X } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState, type RefObject } from "react";
import type { DaemonClient } from "@imperium/client";
import type { FilesRootsResult, TerminalInfo } from "@imperium/protocol";
import { EmptyState, IconButton, Notice, Tabs, tabPanelProps, useConfirm } from "@imperium/ui";

import { LoadingState } from "../components/LoadingState";
import { attachedUrl } from "../daemon/userCall.ts";
import { fileCaller } from "../files/caller.ts";
import { openAt } from "../files/openAt.ts";
import { useSettings } from "../settings/settings";
import { bindingFor } from "../settings/shortcuts.ts";
import { openExternal } from "../shared/openExternal.ts";
import {
  attachTerminal,
  closeTerminal,
  detachTerminal,
  fromBase64,
  listTerminals,
  newStream,
  openTerminal,
  replayed,
  resizeTerminal,
  take,
  type Result,
  type TerminalEvent,
} from "./attach.ts";
import { createSender, keyAction } from "./keys.ts";
import { classifyLink, cleanAddress, cleanTitle, pastePlan, type LinkVerdict } from "./links.ts";

/** How long the bell's mark stays. */
const BELL_MS = 3000;

const CLOSING_NOTE = "Shells end about 10 seconds after Imperium closes, unless Imperium Core is kept running.";

export function TerminalPanel({ sessionId, client, onNewSession }: { sessionId: string | null; client: DaemonClient | null; onNewSession?: () => void }) {
  if (!isTauri()) {
    return (
      <div className="terminal">
        <EmptyState className="compact" icon={SquareTerminal} title="Desktop app only" body="Terminals run in the Imperium desktop app, on this computer." />
      </div>
    );
  }
  if (client?.daemon?.server === true) {
    return (
      <div className="terminal">
        <EmptyState
          className="compact"
          icon={SquareTerminal}
          title="Not available on a server"
          body="A server opens no terminal for a connected app. Use a shell on the server, for example over SSH."
        />
      </div>
    );
  }
  if (sessionId === null) {
    return (
      <div className="terminal">
        <EmptyState
          className="compact"
          icon={SquareTerminal}
          title="No session open"
          body="A terminal starts in the folder of the open session."
          action={onNewSession && <button onClick={onNewSession}>New session</button>}
        />
      </div>
    );
  }
  if (client === null) {
    return (
      <div className="terminal">
        <Notice tone="warn" title="Offline">
          Terminals return when the connection to Imperium Core does.
        </Notice>
      </div>
    );
  }
  return <SessionTerminals key={sessionId} sessionId={sessionId} client={client} />;
}

type Listed = { kind: "loading" } | { kind: "error"; message: string } | { kind: "ready"; terminals: TerminalInfo[] };

/** The terminals of one session: the list, the tabs and the one shown. */
function SessionTerminals({ sessionId, client }: { sessionId: string; client: DaemonClient }) {
  const url = attachedUrl();
  const [listed, setListed] = useState<Listed>({ kind: "loading" });
  const [chosen, setChosen] = useState<string | null>(null);
  const [opened, setOpened] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [bell, setBell] = useState<string | null>(null);
  const idBase = useId();

  const load = useCallback(async () => {
    const answer = await listTerminals(url, sessionId);
    setListed(answer.ok ? { kind: "ready", terminals: answer.value.terminals } : { kind: "error", message: answer.error });
  }, [url, sessionId]);
  useEffect(() => void load(), [load]);

  useEffect(() => {
    if (bell === null) return;
    const timer = window.setTimeout(() => setBell(null), BELL_MS);
    return () => window.clearTimeout(timer);
  }, [bell]);

  const change = useCallback((next: (all: TerminalInfo[]) => TerminalInfo[]) => {
    setListed((now) => (now.kind === "ready" ? { kind: "ready", terminals: next(now.terminals) } : now));
  }, []);
  const update = useCallback((info: TerminalInfo) => change((all) => all.map((old) => (old.terminal_id === info.terminal_id ? info : old))), [change]);
  const rename = useCallback(
    (id: string, title: string) => change((all) => all.map((old) => (old.terminal_id === id ? { ...old, title } : old))),
    [change],
  );
  const drop = useCallback((id: string) => change((all) => all.filter((old) => old.terminal_id !== id)), [change]);

  const open = async () => {
    setBusy(true);
    setProblem(null);
    const answer = await openTerminal(url, sessionId);
    setBusy(false);
    if (!answer.ok) return setProblem(answer.error);
    change((all) => [...all, answer.value]);
    setChosen(answer.value.terminal_id);
    setOpened(answer.value.terminal_id);
  };
  const close = async (id: string): Promise<boolean> => {
    setProblem(null);
    const answer = await closeTerminal(url, id);
    if (answer.ok) drop(id);
    else setProblem(answer.error);
    return answer.ok;
  };
  const restart = async (id: string) => {
    if (await close(id)) await open();
  };

  if (listed.kind === "loading") {
    return (
      <div className="terminal">
        <LoadingState label="Loading terminals…" />
      </div>
    );
  }
  if (listed.kind === "error") {
    return (
      <div className="terminal">
        <Notice tone="danger" title="Terminals are not available" action={<button onClick={() => void load()}>Try again</button>}>
          {listed.message}
        </Notice>
      </div>
    );
  }
  const shown = listed.terminals.find((info) => info.terminal_id === chosen) ?? listed.terminals[0];
  return (
    <div className="terminal">
      {problem && (
        <Notice tone="danger" title="The terminal did not start or close">
          {problem}
        </Notice>
      )}
      {!shown ? (
        <EmptyState
          className="compact"
          icon={SquareTerminal}
          title="No terminal open"
          body={CLOSING_NOTE}
          action={
            <button className="primary" disabled={busy} onClick={() => void open()}>
              New terminal
            </button>
          }
        />
      ) : (
        <>
          <div className="terminal-bar">
            <Tabs
              className="terminal-tabs"
              label="Terminals"
              idBase={idBase}
              value={shown.terminal_id}
              onChange={setChosen}
              items={listed.terminals.map((info, at) => ({
                id: info.terminal_id,
                label: `${at + 1}: ${cleanTitle(info.title) || "Terminal"}`,
                badge:
                  bell === info.terminal_id ? (
                    <Bell role="img" aria-label="Bell" />
                  ) : info.state === "exited" ? (
                    <span className="muted">exited</span>
                  ) : undefined,
              }))}
            />
            <IconButton icon={Plus} label="New terminal" size="sm" disabled={busy} onClick={() => void open()} />
            <IconButton icon={X} label="Close terminal" size="sm" onClick={() => void close(shown.terminal_id)} />
          </div>
          <div className="terminal-page" {...tabPanelProps(idBase, shown.terminal_id)}>
            <TerminalView
              key={shown.terminal_id}
              url={url}
              client={client}
              sessionId={sessionId}
              terminalId={shown.terminal_id}
              label={cleanTitle(shown.title) || "Terminal"}
              fresh={opened === shown.terminal_id}
              onAttached={() => setOpened(null)}
              onInfo={update}
              onTitle={rename}
              onBell={setBell}
              onClosed={drop}
            />
          </div>
          {shown.state === "exited" && (
            <p role="status" className="terminal-exited">
              <span>{shown.exit_code === null ? "The shell ended." : `The shell exited with code ${shown.exit_code}.`}</span>
              <button className="small" disabled={busy} onClick={() => void restart(shown.terminal_id)}>
                Restart
              </button>
            </p>
          )}
        </>
      )}
    </div>
  );
}

type ViewProps = {
  url: string;
  client: DaemonClient;
  sessionId: string;
  terminalId: string;
  label: string;
  /** A terminal the user just opened, not yet shown: it takes the keyboard, and the queries in its replay still wait for an answer. */
  fresh: boolean;
  onAttached: () => void;
  onInfo: (info: TerminalInfo) => void;
  onTitle: (terminalId: string, title: string) => void;
  onBell: (terminalId: string) => void;
  onClosed: (terminalId: string) => void;
};

/** What a view says when it cannot show live output; `retry` when attaching again may help. */
type Trouble = { message: string; retry: boolean };

/** One terminal on screen, with what it says about links, pastes and the connection. */
function TerminalView(props: ViewProps) {
  const host = useRef<HTMLDivElement>(null);
  const [attempt, setAttempt] = useState(0);
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [hovered, setHovered] = useState<string | null>(null);
  const [dialog, confirm] = useConfirm();
  const shortcuts = useSettings().shortcuts;
  // The screen lives as long as the terminal and the attempt; it reads what changes from here.
  const latest = useRef({ ...props, confirm, shortcuts });
  latest.current = { ...props, confirm, shortcuts };

  useScreen(host, latest, attempt, {
    trouble: setTrouble,
    note: setNote,
    hover: setHovered,
    again: () => setAttempt((count) => count + 1),
  });

  return (
    <>
      {trouble && (
        <Notice
          tone="danger"
          title="Terminal not connected"
          action={trouble.retry ? <button onClick={() => setAttempt((count) => count + 1)}>Try again</button> : undefined}
        >
          {trouble.message}
        </Notice>
      )}
      {note && (
        <Notice tone="warn" action={<button onClick={() => setNote(null)}>Dismiss</button>}>
          {note}
        </Notice>
      )}
      <div ref={host} className="terminal-screen" role="group" aria-label={`Terminal: ${props.label}`} data-terminal-host="" />
      <p className="terminal-hover muted" aria-live="polite">
        {hovered}
      </p>
      {dialog}
    </>
  );
}

type Says = {
  trouble: (trouble: Trouble | null) => void;
  note: (note: string | null) => void;
  hover: (address: string | null) => void;
  /** Start over: a new screen, attached again, with the daemon's replay. */
  again: () => void;
};

type Latest = RefObject<ViewProps & { confirm: ReturnType<typeof useConfirm>[1]; shortcuts: ReturnType<typeof useSettings>["shortcuts"] }>;

/** The theme and font of the emulator, read from the app's tokens through `probe`. */
function fromTokens(probe: HTMLElement): { theme: ITheme; fontFamily: string; fontSize: number } {
  const style = probe.style;
  const colour = (token: string): string => {
    style.color = `var(${token})`;
    return getComputedStyle(probe).color;
  };
  style.fontFamily = "var(--font-code)";
  style.fontSize = "var(--fs-code)";
  const { fontFamily, fontSize } = getComputedStyle(probe);
  const text = colour("--text");
  const background = colour("--code-bg");
  const subtle = colour("--text-subtle");
  return {
    fontFamily,
    fontSize: Number.parseFloat(fontSize),
    theme: {
      background,
      foreground: text,
      cursor: text,
      cursorAccent: background,
      selectionBackground: colour("--accent-soft"),
      black: subtle,
      brightBlack: subtle,
      white: text,
      brightWhite: text,
      red: colour("--danger"),
      green: colour("--ok"),
      yellow: colour("--warn"),
      blue: colour("--link"),
    },
  };
}

/** The text a link stands under, from the buffer's cells (`range` counts from 1, both ends in). */
function textIn(xterm: Terminal, range: IBufferRange): string {
  const rows = Array.from({ length: range.end.y - range.start.y + 1 }, (_, at) => range.start.y + at);
  return rows
    .map((row) =>
      xterm.buffer.active.getLine(row - 1)?.translateToString(true, row === range.start.y ? range.start.x - 1 : 0, row === range.end.y ? range.end.x : xterm.cols),
    )
    .join("");
}

const linkBody = (verdict: Exclude<LinkVerdict, { kind: "refused" }>) => (
  <dl className="terminal-link">
    <dt>Address</dt>
    <dd>{verdict.address}</dd>
    {verdict.kind === "web" && (
      <>
        <dt>{verdict.punycode ? "Site (internationalised name, in punycode)" : "Site"}</dt>
        <dd>{verdict.host}</dd>
      </>
    )}
    {verdict.text !== null && (
      <>
        <dt>Shown in the terminal as</dt>
        <dd>{verdict.text}</dd>
      </>
    )}
  </dl>
);

/** Asks before a link from the terminal opens; a refused one says why. */
async function followLink(latest: Latest, says: Says, address: string, visible: string): Promise<void> {
  const view = latest.current;
  if (!view) return;
  const roots = address.startsWith("file:")
    ? await fileCaller(view.client).call<FilesRootsResult>("files.roots", { session_id: view.sessionId }).then(
        (answer) => answer.roots,
        () => [],
      )
    : [];
  const verdict = classifyLink(address, visible, roots);
  if (verdict.kind === "refused") return says.note(`Link not opened. ${verdict.reason}`);
  const file = verdict.kind === "file";
  const yes = await view.confirm({
    title: file ? "Open this file?" : "Open this link?",
    body: linkBody(verdict),
    confirmLabel: file ? "Open file" : "Open link",
  });
  if (!yes) return;
  if (verdict.kind === "file") return openAt(verdict.root, verdict.path, verdict.line, verdict.column);
  await openExternal(verdict.address).catch((failure: unknown) => says.note(`Link not opened. ${String(failure)}`));
}

/** Moves the keyboard from the terminal to the first control after its panel. */
function leaveTerminal(host: HTMLElement): boolean {
  const panel = host.closest("[data-panel]") ?? host;
  const reachable = [...document.querySelectorAll<HTMLElement>('button, [href], input, textarea, [tabindex]:not([tabindex="-1"])')].filter(
    (element) => !panel.contains(element) && !element.matches(":disabled") && element.getClientRects().length > 0,
  );
  const next = reachable.find((element) => panel.compareDocumentPosition(element) & Node.DOCUMENT_POSITION_FOLLOWING) ?? reachable[0];
  next?.focus();
  return next !== undefined;
}

/** Runs the emulator in `host` for one terminal and one attempt, and detaches when it goes. */
function useScreen(host: RefObject<HTMLDivElement | null>, latest: Latest, attempt: number, says: Says): void {
  const spoken = useRef(says);
  spoken.current = says;
  const { url, terminalId } = latest.current!;
  useEffect(() => {
    const element = host.current;
    if (!element) return;
    const tell = spoken.current;
    tell.trouble(null);
    const probe = document.createElement("span");
    probe.className = "visually-hidden";
    element.append(probe);
    const follow = (address: string, visible: string) => void followLink(latest, spoken.current, address, visible);
    const hover = (address: string | null) => spoken.current.hover(address === null ? null : cleanAddress(address));
    const xterm: Terminal = new Terminal({
      ...fromTokens(probe),
      allowProposedApi: true,
      screenReaderMode: true,
      minimumContrastRatio: 4.5,
      scrollback: 5000,
      // Every window and title report stays off, so output cannot make the emulator type one back.
      windowOptions: {},
      linkHandler: {
        activate: (_event, address, range) => follow(address, textIn(xterm, range)),
        hover: (_event, address) => hover(address),
        leave: () => hover(null),
        // `file:` reaches `classifyLink`, which refuses every other scheme.
        allowNonHttpProtocols: true,
      },
    });
    const fit = new FitAddon();
    xterm.loadAddon(fit);
    xterm.loadAddon(new Unicode11Addon());
    xterm.unicode.activeVersion = "11";
    xterm.loadAddon(new WebLinksAddon((_event, address) => follow(address, address), { hover: (_event, address) => hover(address), leave: () => hover(null) }));
    xterm.open(element);
    fit.fit();

    const sender = createSender(url, terminalId);
    const mac = /Mac/.test(navigator.platform);
    const view = { live: false, gone: false, stream: newStream() };
    const sent = (answer: Result<null>) => {
      if (!answer.ok && !view.gone) spoken.current.trouble({ message: answer.error, retry: true });
    };
    // While an older terminal's replay is written the emulator answers queries the shell asked long
    // ago; those, and anything typed before the replay is on screen, are not sent.
    xterm.onData((data) => void (view.live && sender.text(data).then(sent)));
    xterm.onBinary((data) => void (view.live && sender.binary(data).then(sent)));
    xterm.onResize(({ cols, rows }) => void resizeTerminal(url, terminalId, cols, rows));
    xterm.onTitleChange((title) => latest.current?.onTitle(terminalId, cleanTitle(title)));
    xterm.onBell(() => latest.current?.onBell(terminalId));
    xterm.attachCustomKeyEventHandler((event) => {
      const action = keyAction(event, bindingFor(latest.current?.shortcuts, "terminal.leave"), mac);
      if (action === "shell") return true;
      // A paste is left to the platform, which raises the `paste` event handled below.
      if (action === "paste" || event.type !== "keydown") return false;
      event.preventDefault();
      if (action === "leave") {
        if (!leaveTerminal(element)) xterm.blur();
      } else if (xterm.hasSelection()) {
        // With nothing selected the clipboard is left as it is.
        void navigator.clipboard.writeText(xterm.getSelection());
      }
      return false;
    });

    const paste = async (text: string) => {
      const plan = pastePlan(text, xterm.modes.bracketedPasteMode);
      if (plan.text === "") return;
      if (plan.confirm) {
        const yes = await latest.current?.confirm({
          title: "Paste several lines?",
          body: "This shell runs each line as it arrives.",
          confirmLabel: "Paste",
        });
        if (!yes || view.gone) return;
      }
      xterm.paste(plan.text);
      xterm.focus();
    };
    const onPaste = (event: ClipboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      void paste(event.clipboardData?.getData("text/plain") ?? "");
    };
    // Dropped text would reach the shell without passing the paste rules.
    const onDrop = (event: DragEvent) => {
      event.preventDefault();
      event.stopPropagation();
    };
    // Keys in the terminal are the shell's: the window's shortcuts do not see them.
    const onKey = (event: KeyboardEvent) => event.stopPropagation();
    element.addEventListener("paste", onPaste, true);
    element.addEventListener("drop", onDrop, true);
    element.addEventListener("dragover", onDrop, true);
    element.addEventListener("keydown", onKey);

    const onEvent = (event: TerminalEvent) => {
      if (view.gone) return;
      if (event.type === "output") {
        const step = take(view.stream, { seq: event.seq, bytes: fromBase64(event.data) });
        view.stream = step.stream;
        step.write.forEach((bytes) => xterm.write(bytes));
      } else if (event.type === "lagged") spoken.current.again();
      else if (event.type === "changed") latest.current?.onInfo(event.info);
      else if (event.type === "closed") latest.current?.onClosed(terminalId);
      else if (event.type === "disconnected") spoken.current.trouble({ message: "The connection to Imperium Core ended.", retry: true });
      else spoken.current.trouble({ message: event.reason, retry: false });
    };
    void attachTerminal(url, terminalId, null, onEvent).then((answer) => {
      if (view.gone) return;
      if (!answer.ok) return spoken.current.trouble({ message: answer.error, retry: true });
      const replay = fromBase64(answer.value.replay);
      latest.current?.onInfo(answer.value.info);
      const fresh = latest.current?.fresh === true;
      // A shell that just started waits for the answer to its first queries (ConPTY asks for the
      // cursor position before it shows anything), so a new terminal's replay is answered.
      if (fresh) view.live = true;
      if (answer.value.truncated) spoken.current.note("The oldest output of this terminal is no longer kept.");
      xterm.write(replay, () => {
        view.live = true;
      });
      const step = replayed(view.stream, { seq: answer.value.seq, bytes: replay });
      view.stream = step.stream;
      step.write.forEach((bytes) => xterm.write(bytes));
      void resizeTerminal(url, terminalId, xterm.cols, xterm.rows);
      if (fresh) {
        xterm.focus();
        latest.current?.onAttached();
      }
    });

    // A hidden or folded panel has no size; the addon leaves the grid as it was then.
    const resized = new ResizeObserver(() => fit.fit());
    resized.observe(element);
    const themed = new MutationObserver(() => {
      const next = fromTokens(probe);
      xterm.options = next;
      fit.fit();
    });
    themed.observe(document.documentElement, { attributes: true });

    return () => {
      view.gone = true;
      resized.disconnect();
      themed.disconnect();
      element.removeEventListener("paste", onPaste, true);
      element.removeEventListener("drop", onDrop, true);
      element.removeEventListener("dragover", onDrop, true);
      element.removeEventListener("keydown", onKey);
      xterm.dispose();
      probe.remove();
      spoken.current.hover(null);
      void detachTerminal(url, terminalId);
    };
  }, [host, latest, url, terminalId, attempt]);
}
