import { lstatSync } from 'node:fs';
import { Worker } from 'node:worker_threads';
import { render } from './events.mjs';

const ADAPTERS = {
  codex: () => import('../hosts/codex.mjs'),
  antigravity: () => import('../hosts/antigravity.mjs'),
  claude: () => import('../hosts/claude.mjs'),
};
const WORKER_URL = new URL('./guard-worker.mjs', import.meta.url);
/** Longest a guard analysis may take, its Git queries included. */
export const ANALYSIS_TIMEOUT_MS = 5000;
const RESTORE = 'If every command is denied, reinstall the Doctrine pack from a terminal outside this agent and restart the host.';
const ANALYSIS_ERROR = `DOCTRINE-DENY:guard-error: Shell guard analysis failed, so nothing ran. Retry with a simpler command. ${RESTORE}`;
const ANALYSIS_TIMEOUT = 'DOCTRINE-DENY:guard-timeout: Shell guard analysis exceeded its deadline, so nothing ran. '
  + `Retry, or split the command into simple ones. ${RESTORE}`;
const WORKER_MISSING = 'DOCTRINE-DENY:guard-missing: The packaged shell guard worker is missing, so no command can be checked and nothing ran. '
  + 'Reinstall the Doctrine pack from a terminal outside this agent and restart the host.';

/** Render a portable guard denial even when its host adapter is unavailable. */
export function portableDenial(host, reason = ANALYSIS_ERROR) {
  const decision = { decision: 'deny', reason };
  return host === 'antigravity' ? decision : render(decision);
}

function workerDecision(message) {
  if (message?.decision === 'allow' && message.reason === undefined) {
    return { status: 'decision', value: { decision: 'allow' } };
  }
  if (message?.decision === 'deny' && typeof message.reason === 'string' && message.reason.trim()) {
    return { status: 'decision', value: { decision: 'deny', reason: message.reason } };
  }
  return { status: 'failed' };
}

// The parser runs synchronously. A timer in its own thread could never interrupt a stalled parse.
async function runGuard(event, guard, timeoutMs) {
  const controller = guard ? new AbortController() : null;
  const cutoff = performance.now() + timeoutMs;
  const timedOut = { status: 'timeout' };
  let worker;
  let timer;
  try {
    const deadline = new Promise(resolve => { timer = setTimeout(() => resolve(timedOut), timeoutMs); });
    if (!guard) {
      const cutoffNs = process.hrtime.bigint() + BigInt(Math.max(0, Math.floor(timeoutMs * 1e6)));
      // `stdout: true` keeps stray worker output off the wrapper's stdout, where it would corrupt the decision.
      worker = new Worker(WORKER_URL, { workerData: { event, cutoffNs }, stdout: true });
    }
    const result = worker ? new Promise(resolve => {
      worker.once('message', message => resolve(workerDecision(message)));
      worker.once('error', () => resolve({ status: 'failed' }));
      worker.once('exit', () => resolve({ status: 'failed' }));
    }) : Promise.resolve().then(() => guard(event, controller.signal)).then(workerDecision, () => ({ status: 'failed' }));
    const settled = await Promise.race([result, deadline]);
    // A worker message or promise continuation may run before an already-due timer.
    return performance.now() >= cutoff ? timedOut : settled;
  } finally {
    clearTimeout(timer);
    controller?.abort();
    // Retain the error listener through shutdown. Worker exit clears its listeners.
    await worker?.terminate();
  }
}

/** Run a matched shell guard, retire its worker, and render the outcome in the host's protocol. */
export async function portableHook(host, input, guard, timeoutMs = ANALYSIS_TIMEOUT_MS) {
  try {
    if (!Object.hasOwn(ADAPTERS, host) || !input) return portableDenial(host);
    const adapter = await ADAPTERS[host]();
    const event = adapter.parse(input);
    if (!event.event && !(input.hook_event_name || input.hookEventName)) return portableDenial(host);
    if (event.event !== 'pre_tool') return null;
    if (event.tool !== 'shell') return event.tool ? null : portableDenial(host);
    if (!guard && lstatSync(WORKER_URL, { throwIfNoEntry: false }) === undefined) {
      process.stderr.write('DOCTRINE-HOOK:missing-worker: Packaged shell guard worker is missing.\n');
      return portableDenial(host, WORKER_MISSING);
    }
    const result = await runGuard(event, guard, timeoutMs);
    if (result.status === 'decision') return adapter.render(result.value);
    if (result.status === 'timeout') return portableDenial(host, ANALYSIS_TIMEOUT);
    return portableDenial(host);
  } catch {
    return portableDenial(host);
  }
}
