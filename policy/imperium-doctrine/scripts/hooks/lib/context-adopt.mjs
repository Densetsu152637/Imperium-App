// Doctrine kept its context index in <host folder>/imperium-doctrine; the pinned context tool reads
// <host folder>/imperium-tools. A scope that is in use is copied across once, so its lookups keep working. The old
// file is only read: a session on an older Doctrine keeps it, and nothing is moved or deleted.
import { createHash } from 'node:crypto';
import { existsSync, renameSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { openScope, resolveScope } from '../../context/policy.mjs';
import { tryCatch } from '../../lib/helpers.mjs';

const NAMED_SCOPE = /--scope[\s='"\\]+([a-f0-9]{64})/gu;

const scopeName = (key) => `scope-${key}.sqlite`;

const hostRoot = (env, host) => (host === 'claude'
  ? env.CLAUDE_CONFIG_DIR || join(homedir(), '.claude')
  : env.CODEX_HOME || join(homedir(), '.codex'));

/** The key the context tool gives this hook input's own scope, or null. */
function ownKey(input, host) {
  const { session_id: session, agent_id: agent, cwd } = input ?? {};
  if (typeof session !== 'string' || typeof cwd !== 'string') return null;
  return createHash('sha256').update(JSON.stringify([host, session, agent ?? '', resolve(cwd)])).digest('hex');
}

/**
 * A consistent copy of a database that another process may be writing. It is built beside the target and renamed into
 * place, so the final name never holds part of a database, even when the hook is killed. An existing target is left as
 * it is (the rename keeps one link, which the context tool requires of its files).
 */
function copyDatabase(from, to) {
  const { DatabaseSync } = process.getBuiltinModule('node:sqlite');
  const temporary = `${to}.${process.pid}.tmp`;
  const db = new DatabaseSync(from, { readOnly: true });
  try {
    rmSync(temporary, { force: true });
    db.prepare('VACUUM INTO ?').run(temporary);
    if (!existsSync(to)) renameSync(temporary, to);
  } finally {
    db.close();
    rmSync(temporary, { force: true });
  }
}

/**
 * Copy this hook input's scope, and any scope its shell command names, from the old folder. Returns the number copied.
 * With an explicit data folder the tool reads the same place as before, so there is nothing to do.
 */
export function adoptContext(input, env = process.env, host = 'codex') {
  if (env.IMPERIUM_CONTEXT_DIR || env.DOCTRINE_DATA_DIR) return 0;
  const adopted = tryCatch(() => {
    const oldBase = join(hostRoot(env, host), 'imperium-doctrine');
    const oldDirectory = join(oldBase, 'context-index', host);
    const newDirectory = join(hostRoot(env, host), 'imperium-tools', 'context-index', host);
    const command = String(input?.tool_input?.command ?? '');
    const keys = [ownKey(input, host), ...[...command.matchAll(NAMED_SCOPE)].map((match) => match[1])];
    // Two existence checks per key on every later call: the Windows permission check runs only when a copy is due.
    const due = [...new Set(keys)].filter((key) => key
      && existsSync(join(oldDirectory, scopeName(key))) && !existsSync(join(newDirectory, scopeName(key))));
    if (!due.length) return 0;
    // Creating the own scope through the tool makes the new folder with its own safety checks and registration.
    const own = resolveScope(input, env, host);
    if (!own) return 0;
    return due.filter((key) => {
      const old = openScope(key, { ...env, DOCTRINE_DATA_DIR: oldBase }, host);
      return old && tryCatch(() => copyDatabase(old.file, join(dirname(own.file), scopeName(key)))).ok;
    }).length;
  });
  return adopted.ok ? adopted.value : 0;
}
