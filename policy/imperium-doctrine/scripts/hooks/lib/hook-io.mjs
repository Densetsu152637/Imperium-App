// Shared hook IO: stdin parsing, output helpers, paths, trace logging.
import { dataDir } from './data-dir.mjs';
import { ANALYSIS_TIMEOUT_MS, portableDenial, portableHook } from './portable-hook.mjs';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const RESULT_SCHEMA_ID = 'doctrine-result/1';
export { dataDir, PLUGIN_DIR_ID } from './data-dir.mjs';

const STDIN_TIMEOUT_MS = 10000;
const STDIN_IDLE_MS = 3000;
const REQUIRED_STDIN_TIMEOUT_MS = 1000;
// Input, analysis and Git queries of the portable guard share this deadline, counted from process start. The shortest
// host limit is Codex's 20 s; a host that ends the hook first may run the command unchecked.
const PORTABLE_DEADLINE_MS = 12000;
const STDIN_MAX_BYTES = 8 * 1024 * 1024;
const INPUT_DENIALS = {
  oversized: 'Hook input exceeded the byte limit. Shorten the command, or put its data in a file.',
  timeout: 'Hook input exceeded the total read deadline. Retry the command. If this repeats, restart the host.',
  interrupted: 'Hook input was interrupted. Retry the command. If this repeats, restart the host.',
};

/** Read a single bounded hook event. Only complete results carry text. */
export function readHookInput(stream, { timeoutMs = STDIN_TIMEOUT_MS, idleMs = STDIN_IDLE_MS } = {}) {
  return new Promise(resolve => {
    if (stream.readableEnded) return resolve({ status: 'complete', text: '' });
    if (stream.destroyed) return resolve({ status: 'interrupted' });

    const chunks = [];
    let size = 0;
    const deadline = performance.now() + timeoutMs;
    let idleTimer;
    const text = () => Buffer.concat(chunks, size).toString('utf8');
    const finish = result => {
      clearTimeout(timer);
      clearTimeout(idleTimer);
      stream.off('data', onData);
      stream.off('end', onEnd);
      stream.off('error', onInterrupted);
      stream.off('close', onInterrupted);
      stream.pause();
      resolve(result);
    };
    const onTimeout = () => finish({ status: 'timeout' });
    const onEnd = () => performance.now() >= deadline ? onTimeout() : finish({ status: 'complete', text: text() });
    const onInterrupted = () => finish({ status: 'interrupted' });
    const onIdle = () => {
      if (performance.now() >= deadline) return onTimeout();
      const pending = text();
      const input = parseInput(pending);
      if (input) finish({ status: 'complete', text: pending, input });
    };
    const armIdle = () => {
      clearTimeout(idleTimer);
      idleTimer = setTimeout(onIdle, idleMs);
    };
    const onData = chunk => {
      if (performance.now() >= deadline) return onTimeout();
      const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      if (size + bytes.length > STDIN_MAX_BYTES) return finish({ status: 'oversized' });
      size += bytes.length;
      chunks.push(bytes);
      armIdle();
    };
    const timer = setTimeout(onTimeout, timeoutMs);
    stream.once('end', onEnd);
    stream.once('error', onInterrupted);
    stream.once('close', onInterrupted);
    armIdle();
    stream.on('data', onData);
  });
}

/** Read all of stdin as text. Resolves to '' on error or timeout. */
export function readStdin(timeoutMs = STDIN_TIMEOUT_MS) {
  return new Promise((resolve) => {
    const chunks = [];
    let size = 0;
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      process.stdin.pause();
      resolve(size > STDIN_MAX_BYTES ? '' : Buffer.concat(chunks).toString('utf8'));
    };
    const timer = setTimeout(() => { size = Infinity; finish(); }, timeoutMs);
    timer.unref?.();
    try {
      process.stdin.on('data', (c) => {
        size += c.length;
        if (size <= STDIN_MAX_BYTES) chunks.push(c);
      });
      process.stdin.on('end', finish);
      process.stdin.on('error', finish);
      process.stdin.on('close', finish);
    } catch {
      finish();
    }
  });
}

/**
 * A subagent's plan check, loaded on demand and added to a guard that already runs. A fault in it denies the
 * subagent's call where the plan tool keeps a registry of live plans, and never reaches root or the guard it is
 * added to.
 */
export async function planDecision(input, env, load) {
  if (!isSubagent(input)) return null;
  try {
    return (await load()).handle(input, env);
  } catch {
    // Decided here, without the failed module: no registry file, no live plan to protect.
    const state = env.IMPERIUM_PLAN_STATE_DIR || path.join(os.homedir(), '.imperium-tools', 'plan-state');
    if (!fs.existsSync(path.join(state, 'live.json'))) return null;
    return preToolDecision('deny', 'DOCTRINE-DENY:plan-unreadable: the plan check failed. Report it to root.');
  }
}

/** Parse hook input. Returns a plain object or null. */
export function parseInput(text) {
  try {
    const t = String(text ?? '').replace(/^\uFEFF/, '').trim();
    if (!t) return null;
    const v = JSON.parse(t);
    return v && typeof v === 'object' && !Array.isArray(v) ? v : null;
  } catch {
    return null;
  }
}

/** The value when it is a string, else an empty string. */
export function str(v) {
  return typeof v === 'string' ? v : '';
}

/** True when the hook input comes from a subagent (non-empty agent_id). */
export function isSubagent(input) {
  return typeof input?.agent_id === 'string' && input.agent_id.trim() !== '';
}

/** The plugin root: CLAUDE_PLUGIN_ROOT, else the repository root two levels above scripts/. */
export function pluginRoot(env = process.env) {
  if (env.CLAUDE_PLUGIN_ROOT) return env.CLAUDE_PLUGIN_ROOT;
  return path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..', '..');
}

/** The user's home folder; the one place hooks read it, so path logic elsewhere stays free of OS lookups. */
export function homeDir() {
  return os.homedir();
}

/** Path of the lesson candidates file in the data directory. */
export function candidatesPath(env = process.env) {
  return path.join(dataDir(env), 'lesson-candidates.jsonl');
}

/** Path of the result schema: DOCTRINE_RESULT_SCHEMA, else the template under the plugin root. */
export function resultSchemaPath(env = process.env) {
  return env.DOCTRINE_RESULT_SCHEMA || path.join(pluginRoot(env), 'templates', 'subagent-result.schema.json');
}

/** A file-name-safe segment from any value: unsafe characters become "_", at most 120 characters, never empty or dots only. */
export function safeSegment(s) {
  const seg = String(s ?? '').replace(/[^A-Za-z0-9._-]/g, '_').slice(0, 120);
  return seg === '' || /^\.+$/.test(seg) ? '_' : seg;
}

/** Parse a JSON file (BOM tolerated). Returns the value, or null when it is missing or invalid. */
export function readJsonFile(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  } catch {
    return null;
  }
}

/** Append one JSON line to a file, creating its folder. May throw on IO errors. */
export function appendJsonl(file, obj) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.appendFileSync(file, JSON.stringify(obj) + '\n', 'utf8');
}

/** Append a trace line when DOCTRINE_HOOK_TRACE=1. Never throws. */
export function trace(hook, input, info, env = process.env) {
  if (env.DOCTRINE_HOOK_TRACE !== '1') return;
  try {
    appendJsonl(path.join(dataDir(env), 'hook-trace.jsonl'), {
      ts: new Date().toISOString(),
      hook,
      event: str(input?.hook_event_name),
      tool: str(input?.tool_name),
      agent_id: str(input?.agent_id),
      session_id: str(input?.session_id),
      ...info,
    });
  } catch {
    /* tracing must never affect behavior */
  }
}

/** A PreToolUse hook output carrying a permission decision ("allow", "deny" or "ask") and its reason. */
export function preToolDecision(decision, reason) {
  return {
    hookSpecificOutput: {
      hookEventName: 'PreToolUse',
      permissionDecision: decision,
      permissionDecisionReason: reason,
    },
  };
}

/** Run a hook: read stdin, call handler(input, env), print its JSON result, always exit 0. */
export async function runHook(name, handler, env = process.env, host = env.DOCTRINE_HOST || 'claude', opts = {}) {
  process.exitCode = 0;
  const portable = name === 'git-guard' && !['claude', 'claude-code'].includes(host);
  let input = null;
  try {
    let out;
    if (portable) {
      const stdin = process.stdin;
      const remaining = () => PORTABLE_DEADLINE_MS - performance.now();
      const result = await readHookInput(stdin, { timeoutMs: Math.min(STDIN_TIMEOUT_MS, remaining()) });
      // Only the one-shot portable launcher owns the pipe after an early decision.
      if (!stdin.readableEnded && !stdin.destroyed) stdin.destroy();
      if (result.status === 'complete') {
        input = result.input ?? parseInput(result.text);
        out = await portableHook(host, input, undefined, Math.min(ANALYSIS_TIMEOUT_MS, remaining()));
      } else {
        trace(name, null, { input: result.status }, env);
        out = portableDenial(host, 'DOCTRINE-DENY:guard-error: ' + INPUT_DENIALS[result.status]);
      }
    } else {
      input = parseInput(await readStdin(opts.requireInput ? REQUIRED_STDIN_TIMEOUT_MS : STDIN_TIMEOUT_MS));
      if (!input && !opts.requireInput) return;
      out = await handler(input, env);
    }
    if (out && typeof out === 'object') {
      trace(name, input, { out: summarize(out) }, env);
      process.stdout.write(JSON.stringify(out) + '\n');
    } else {
      trace(name, input, { out: 'none' }, env);
    }
  } catch (e) {
    if (portable) {
      trace(name, null, { input: 'portable-guard-fault' }, env);
      process.stdout.write(JSON.stringify(portableDenial(host)) + '\n');
      return;
    }
    trace(name, input, { error: String(e?.message ?? e) }, env);
    if (opts.requireInput) {
      const reason = 'DOCTRINE-DENY:D-OWN-012: Policy hook failed. Check the Claude event and Pursue state and retry.';
      process.stdout.write(JSON.stringify(preToolDecision('deny', reason)) + '\n');
    } else if (['git-guard', 'leaf-guard', 'skill-guard', 'intake-gate', 'result-gate'].includes(name)) {
      const reason = 'DOCTRINE-DENY:guard-error: Guard failed.';
      const deny = name === 'result-gate' ? { decision: 'block', reason } : preToolDecision('deny', reason);
      process.stdout.write(JSON.stringify(deny) + '\n');
    }
  }
  process.exitCode = 0;
}

function summarize(out) {
  const h = out.hookSpecificOutput;
  if (h?.permissionDecision) return { decision: h.permissionDecision, reason: str(h.permissionDecisionReason).slice(0, 300) };
  if (out.decision) return { decision: out.decision, reason: str(out.reason).slice(0, 300) };
  if (h?.additionalContext) return { context_chars: h.additionalContext.length };
  return 'output';
}

const GIT_LOCATION = /^GIT_(DIR|WORK_TREE|COMMON_DIR|INDEX_FILE|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|NAMESPACE|PREFIX)$/i;
/** The environment without the variables that send Git to another repository, as Git sets them inside hooks. */
export const withoutGitLocation = (env = process.env) =>
  Object.fromEntries(Object.entries(env).filter(([name]) => !GIT_LOCATION.test(name)));

/** True when the module at metaUrl is the process entry point (so tests can import handlers). */
export function isMain(metaUrl) {
  try {
    if (!process.argv[1]) return false;
    return fs.realpathSync(path.resolve(process.argv[1])) === fs.realpathSync(fileURLToPath(metaUrl));
  } catch {
    return false;
  }
}
