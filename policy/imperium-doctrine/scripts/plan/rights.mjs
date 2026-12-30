// Who may run which command on a live plan. This is the only table; a command that is missing here is refused.
//   any    reading; everybody
//   claim  the holder of the claim of the current folder, for the claimed node only
//   root   the coordinating session
// A plan without a live copy knows no roles: whoever has the folder may edit it.
import { RIGHTS_EXIT } from './claims.mjs';
import { err, ok, usageErr } from './result.mjs';

export const TABLE = Object.freeze({
  show: 'any', status: 'any', list: 'any', ready: 'any', revision: 'any', oversplit: 'any', check: 'any', render: 'any', view: 'any', history: 'any', 'migrate --dry-run': 'any',
  sync: 'any', 'gate show': 'any', 'group show': 'any', 'artifact list': 'any', 'repo show': 'any', 'external list': 'any', 'external link': 'any', 'external refresh': 'any', repair: 'any', 'claim list': 'any', 'live list': 'any',
  'forest show': 'any', 'forest list': 'any', 'forest off': 'any', 'forest group': 'any',
  ...Object.fromEntries(['add', 'set', 'pin', 'unpin', 'rm', 'move', 'join', 'split', 'promote', 'group --apply'].map((a) => [`forest ${a}`, 'root'])),
  update: 'claim', 'claim renew': 'claim', 'claim end': 'claim', 'claim release': 'claim',
  init: 'root', migrate: 'root', add: 'root', set: 'root', 'replace-check': 'root', dep: 'root', merge: 'root', split: 'root', 'move-to-issue': 'root', complete: 'root', accept: 'root', 'import-md': 'root',
  'gate add': 'root', 'gate open': 'root', 'gate close': 'root', 'gate set': 'root', 'group set': 'root', 'artifact register': 'root', 'artifact retire': 'root', 'repo alias': 'root', 'repo rm': 'root', 'external add': 'root', 'external remove': 'root',
  'sync --apply': 'root', 'sync --accept-history': 'root', 'repair --keep-current': 'root',
  'claim take': 'root', 'claim takeover': 'root', 'claim drop': 'root', 'claim reconcile': 'root', 'claim reset': 'root', 'live init': 'root',
  'live adopt': 'root', 'live register-primary': 'root', publish: 'root', 'history --verify': 'root',
});
/** Commands with a second word, and flags that select a different right. */
const WITH_ACTION = ['forest', 'gate', 'group', 'artifact', 'repo', 'external', 'claim', 'live'];
const RIGHT_FLAGS = { migrate: ['dry-run'], sync: ['apply', 'accept-history'], repair: ['keep-current'], history: ['verify'], forest: ['apply'] };

/** { name, who }: the row of the table for a command line. `who` is undefined when there is none. */
export function rightOf(cmd, action, flags) {
  const flag = RIGHT_FLAGS[cmd]?.find((f) => flags[f]);
  const words = WITH_ACTION.includes(cmd) ? `${cmd} ${action ?? ''}`.trim() : cmd;
  const name = flag ? `${cmd === 'forest' ? words : cmd} --${flag}` : WITH_ACTION.includes(cmd) ? `${cmd} ${action ?? ''}`.trim() : cmd;
  return { name, who: Object.hasOwn(TABLE, name) ? TABLE[name] : undefined };
}

const ALLOWED = 'You may read (show, list, ready, history) and, in a folder with a claim, use update, claim renew, claim end and claim release';
export const notAllowed = (message, data = {}) => ({ ...err(message), exit: RIGHTS_EXIT, data: { code: 'not-allowed', ...data } });

/**
 * Take the statement "I am the coordinating session" (--as root) out of the flags: { isRoot, as }. `merge` has a flag of
 * the same name for its target, so there the statement counts only beside a target.
 */
export function readRole(cmd, values = []) {
  if (cmd === 'merge') {
    const at = values.length > 1 ? values.lastIndexOf('root') : -1;
    return ok({ isRoot: at >= 0, as: values.filter((_, i) => i !== at) });
  }
  if (cmd === 'forest') {
    // `forest split` has a flag of this name for its new forest.
    const at = values.lastIndexOf('root');
    return ok({ isRoot: at >= 0, as: values.filter((_, i) => i !== at) });
  }
  if (values.some((v) => v !== 'root')) return usageErr(`${cmd} has no such flag`);
  return ok({ isRoot: values.length > 0, as: [] });
}

/** Refuse a command on a live plan that the caller has no right to. The answer never tells how to get around it. */
export function checkRight({ name, who }, isRoot) {
  if (who === undefined) return notAllowed(`"${name}" is not in the table of rights, so it is refused on a live plan. ${ALLOWED}`);
  if (who === 'root' && !isRoot) return notAllowed(`only the coordinating session may run "${name}" on a live plan. ${ALLOWED}. Report to the coordinating session what you need`);
  return ok(null);
}
