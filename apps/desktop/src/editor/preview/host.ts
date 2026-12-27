// Runs parses in the worker with a time bound: a parse that takes longer than `PARSE_TIMEOUT_MS`
// (counted from when the worker is running, so loading its code is not held against the file)
// ends the worker (a fresh one serves the next parse) and answers "too complex". One parse runs
// at a time; a newer request replaces one still waiting, and one still running is ended, because
// only the latest text is shown. The worker is any object with `postMessage`, `terminate` and an
// `onmessage` slot, so the tests run the real parse in a Node worker thread.

import type { ParseResult } from "./parse.ts";

export const PARSE_TIMEOUT_MS = 2000;

export type WorkerLike = {
  postMessage(message: unknown): void;
  terminate(): void;
  onmessage: ((event: { data: unknown }) => void) | null;
  onerror?: ((event: unknown) => void) | null;
  /** Resolves once the worker runs its code; without it the worker counts as running at once. */
  ready?: Promise<void>;
};

export type ParseHost = {
  /** Parses `source`; resolves null when a newer parse replaced this one. */
  parse(source: string, prefix: string): Promise<ParseResult | null>;
  dispose(): void;
};

type Pending = { id: number; resolve: (result: ParseResult | null) => void; timer?: ReturnType<typeof setTimeout> };

export function createParseHost(spawn: () => WorkerLike, timeoutMs: number = PARSE_TIMEOUT_MS): ParseHost {
  let worker: WorkerLike | null = null;
  let pending: Pending | null = null;
  let next = 0;

  const stop = () => {
    worker?.terminate();
    worker = null;
  };
  const settle = (result: ParseResult | null) => {
    const current = pending;
    if (!current) return;
    pending = null;
    clearTimeout(current.timer);
    current.resolve(result);
  };
  const start = (): WorkerLike => {
    const created = spawn();
    created.onmessage = (event) => {
      const data = event.data as { id: number; result: ParseResult };
      if (pending && data.id === pending.id) settle(data.result);
    };
    created.onerror = () => {
      stop();
      settle({ kind: "too-complex", reason: "The preview stopped while reading it." });
    };
    return created;
  };

  return {
    parse(source, prefix) {
      if (pending) {
        // Only the latest text matters: end the parse in flight.
        stop();
        settle(null);
      }
      worker ??= start();
      const id = ++next;
      return new Promise((resolve) => {
        const request: Pending = { id, resolve };
        const bound = () => {
          if (pending !== request) return;
          request.timer = setTimeout(() => {
            stop();
            settle({ kind: "too-complex", reason: "It takes too long to read." });
          }, timeoutMs);
        };
        pending = request;
        worker!.postMessage({ id, source, prefix });
        if (worker!.ready) void worker!.ready.then(bound);
        else bound();
      });
    },
    dispose() {
      stop();
      settle(null);
    },
  };
}

/** The app's worker: the bundled chunk of worker.ts. */
export function browserWorker(): WorkerLike {
  const worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });
  let started = (): void => {};
  const like: WorkerLike = {
    ready: new Promise((resolve) => (started = resolve)),
    postMessage: (message) => worker.postMessage(message),
    terminate: () => worker.terminate(),
    onmessage: null,
    onerror: null,
  };
  worker.onmessage = (event: MessageEvent<{ ready?: true }>) => {
    if (event.data.ready) started();
    else like.onmessage?.(event);
  };
  worker.onerror = (event) => like.onerror?.(event);
  return like;
}
