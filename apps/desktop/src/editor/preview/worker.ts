// The preview's parse worker: a bundled chunk loaded from the app itself (`default-src 'self'`),
// so a crafted file that is slow to parse stalls this thread, never the window's. Each message is
// `{ id, source, prefix }`; the answer is `{ id, result }` (parse.ts). It first says `{ ready: true }`,
// which starts the host's time bound (host.ts).

import { parseMarkdown } from "./parse.ts";

type Request = { id: number; source: string; prefix: string };

self.onmessage = (event: MessageEvent<Request>) => {
  const { id, source, prefix } = event.data;
  let result;
  try {
    result = parseMarkdown(source, prefix);
  } catch (failure) {
    result = { kind: "too-complex" as const, reason: failure instanceof Error ? failure.message : String(failure) };
  }
  self.postMessage({ id, result });
};

self.postMessage({ ready: true });
