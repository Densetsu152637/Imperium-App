// What stands in for Tauri's native side in the browser. `installTauri` runs in the page before
// the app does: it sets `isTauri`, a minimal `__TAURI_INTERNALS__` (callbacks, events, and
// `invoke`), so `invoke`, `listen` and `Channel` from `@tauri-apps/api` work unchanged. A few
// commands are answered in the page; the `terminal_*` commands go to the test (`__fakeTerminal`),
// which answers and pushes `Channel` messages back through `__deliver`, `runtime_user_call`
// goes to the fake daemon (`__fakeUserCall`), and a command a test registered an answer for goes
// to it (`__fakeNative`).
//
// This replaces the app's native IPC, so it checks no access rule: who may call what is the
// native side's job and is tested there, never here.

export type StandIn = {
  /** The daemon the app is handed by `daemon_endpoint`. */
  connection: { url: string; token: string };
  /** The local documents the app reads at start (`settings`, `layout`, ...), by name. */
  store: Record<string, unknown>;
};

/** Runs in the page. Keep it self-contained: it is serialised into an init script. */
export function installTauri(options: StandIn): void {
  type Callback = (value: unknown) => void;
  const w = window as unknown as Record<string, unknown>;
  const callbacks = new Map<number, Callback>();
  const listeners = new Map<string, Set<number>>();
  const channelIndex = new Map<number, number>();
  const unhandled: string[] = [];
  let nextId = 1;

  const call = (id: number, value: unknown): void => callbacks.get(id)?.(value);

  const invoke = async (command: string, args: Record<string, unknown> = {}): Promise<unknown> => {
    switch (command) {
      case "daemon_endpoint":
        return options.connection;
      case "store_read": {
        // What the app wrote wins over the seed, so a reload opens as it was left.
        const written = sessionStorage.getItem(`__store.${String(args.name)}`);
        if (written !== null) return written;
        const document = options.store[String(args.name)];
        return document === undefined ? null : JSON.stringify(document);
      }
      case "store_write":
        // Kept for the tab's lifetime (a test's page), as the desktop app keeps its files.
        sessionStorage.setItem(`__store.${String(args.name)}`, String(args.contents));
        return null;
      case "daemon_status":
        return {
          running: true,
          pid: null,
          url: options.connection.url,
          bundled: false,
          child: false,
          can_start: false,
          stopped_by_user: false,
          keep_running: true,
          log_path: null,
        };
      case "update_status":
        return {
          current_version: "0.0.0-fake",
          channel: "main",
          installed_channel: "main",
          automatic: false,
          interval_days: 1,
          at_login: false,
          last_checked_ms: null,
          next_check_ms: null,
          state: "idle",
        };
      case "store_folder":
        return "(the harness keeps nothing on disk)";
      case "plugin:event|listen": {
        const event = String(args.event);
        const set = listeners.get(event) ?? new Set<number>();
        set.add(Number(args.handler));
        listeners.set(event, set);
        return Number(args.handler);
      }
      case "plugin:event|unlisten":
        for (const set of listeners.values()) set.delete(Number(args.eventId));
        return null;
      case "plugin:event|emit":
        for (const handler of listeners.get(String(args.event)) ?? []) {
          call(handler, { event: args.event, id: 0, payload: args.payload });
        }
        return null;
      case "runtime_user_call": {
        // The app's own connection: the stand-in hands the call to the fake daemon unchanged.
        const send = w.__fakeUserCall as (method: string, params: unknown) => Promise<unknown>;
        return send(String(args.method), args.params);
      }
      case "files_write": {
        // The save relay: the fake daemon answers, and a refusal is thrown as the app throws it.
        const send = w.__fakeUserCall as (method: string, params: unknown) => Promise<unknown>;
        const answer = (await send("files.write", args.params)) as { refusal?: unknown };
        if (answer.refusal) throw answer.refusal;
        return answer;
      }
      default:
        if (command.startsWith("terminal_")) {
          const send = w.__fakeTerminal as (command: string, args: unknown) => Promise<unknown>;
          // As Tauri sends them: a `Channel` writes itself as `__CHANNEL__:<id>` (its `toJSON`), which
          // Playwright's own way of passing arguments does not ask for.
          return send(command, JSON.parse(JSON.stringify(args)));
        }
        // A command a test answers itself (`native.on` in fixtures.ts): a picked folder, a deleted session.
        {
          const ask = w.__fakeNative as ((command: string, args: unknown) => Promise<{ handled: boolean; value?: unknown }>) | undefined;
          const answer = ask ? await ask(command, args) : { handled: false };
          if (answer.handled) return answer.value ?? null;
        }
        // A browser has no native window effect: the window stays solid unless a test says otherwise.
        if (command === "window_glass") return false;
        // The machine pool's indicator (header and tray): none while nothing is paired.
        if (command === "pool_indicator") return null;
        // The Browser panel's live pane; a still page sends no frame.
        if (command === "browser_pane") return {};
        unhandled.push(command);
        throw new Error(`the harness does not answer the command ${command}`);
    }
  };

  w.isTauri = true;
  w.__unhandledCommands = unhandled;
  w.__TAURI_INTERNALS__ = {
    metadata: {
      currentWindow: { label: "main" },
      currentWebview: { windowLabel: "main", label: "main" },
    },
    invoke,
    transformCallback(callback: Callback, once = false): number {
      const id = nextId++;
      callbacks.set(id, (value) => {
        if (once) callbacks.delete(id);
        callback(value);
      });
      return id;
    },
    unregisterCallback: (id: number) => void callbacks.delete(id),
    convertFileSrc: (path: string) => path,
  };
  w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => undefined };
  // The test pushes a message to a `Channel` the app passed (its argument arrives as `__CHANNEL__:<id>`).
  w.__deliver = (channel: string, message: unknown): void => {
    const id = Number(channel.replace("__CHANNEL__:", ""));
    if (!callbacks.has(id)) throw new Error(`no channel ${channel}`);
    const index = channelIndex.get(id) ?? 0;
    channelIndex.set(id, index + 1);
    call(id, { message, index });
  };
}
