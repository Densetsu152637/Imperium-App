// One live copy of a plan that every worktree and every host edits, and how a command finds it.
//   registry    <state folder>/live.json: plan key -> { name, worktree, plan, base }
//   marker      plan-live.json in the private Git folder of the live copy, so that a lost registry does not turn the live
//               plan into an ordinary one without roles
//   history     .plan.history.jsonl in the plan folder is there from the start, and marks it even when its .git leads nowhere
//   claim file  plan-claim.json in the private Git folder of the claimed worktree, so it can never be committed
// The live copy is a linked, locked Git worktree with a detached HEAD that holds only the plan folder.
import fs from 'node:fs';
import path from 'node:path';
import { git, realPath, repositoryAround, worktreeOf } from './git.mjs';
import { HISTORY_FILE } from './history.mjs';
import { attempt, err, ok, usageErr } from './result.mjs';
import { notAllowed } from './rights.mjs';
import { planKey, stateDir } from './state.mjs';
import { withLock } from './store.mjs';

/** Exit code when a command would write to a branch's own copy of a plan that has a live one. */
const COPY_EXIT = 6;
const FORMAT = 1;
// The name becomes part of a branch name, so Git's rules for these apply too.
const NAME_RE = /^(?!.*\.\.)(?!.*\.lock$)[A-Za-z0-9](?:[A-Za-z0-9._-]{0,38}[A-Za-z0-9_-])?$/;
const CLAIM_FILE = 'plan-claim.json';
const MARKER_FILE = 'plan-live.json';
const registryFile = (env) => path.join(stateDir(env), 'live.json');
const isText = (v) => typeof v === 'string' && v !== '';

/** The registered live plans: { <key>: { name, worktree, plan, base } }. A registry that cannot be read is an error. */
export function readRegistry(env) {
  const file = registryFile(env);
  if (!fs.existsSync(file)) return ok({});
  const read = attempt(() => JSON.parse(fs.readFileSync(file, 'utf8')));
  const plans = read.ok && read.value?.format === FORMAT ? read.value.plans : null;
  const isSound = plans && typeof plans === 'object' && Object.values(plans).every((p) => p && ['name', 'worktree', 'plan', 'base'].every((k) => isText(p[k])));
  return isSound ? ok(plans) : err(`the registry of live plans ${file} cannot be read by this version; nothing was done`);
}

const samePath = (a, b) => attempt(() => realPath(a) === realPath(b)).value === true;
const markerText = (fields) => `${JSON.stringify({ format: FORMAT, ...fields })}\n`;
const readMarker = (gitDir) => {
  const file = path.join(gitDir, MARKER_FILE);
  if (!fs.existsSync(file)) return null;
  const read = attempt(() => JSON.parse(fs.readFileSync(file, 'utf8')));
  return { file, ...(read.ok && read.value && typeof read.value === 'object' ? read.value : {}) };
};

/**
 * A registered live plan that is there: { plan, noWrites }. noWrites is the refusal for every write when nothing in the
 * folder says that it is the plan that was registered.
 */
function present(plan) {
  if (!fs.existsSync(path.join(plan.plan, 'plan.json'))) return err(`the live plan "${plan.name}" is registered at ${plan.plan}, but no plan is there. Nothing was done; the coordinating session has to restore it`);
  const at = repositoryAround(plan.plan);
  if (at && readMarker(at.gitDir)?.key === plan.key) return ok({ plan, noWrites: null });
  const file = at ? path.join(at.gitDir, MARKER_FILE) : `${MARKER_FILE} in the private Git folder of ${plan.worktree}`;
  const { key, name, worktree, base } = plan;
  const content = markerText({ key, inside: path.posix.relative(worktree, plan.plan), name, worktree, plan: plan.plan, base }).trim();
  return ok({ plan, noWrites: {
    ...err(`the live plan "${name}" can only be read now, because its marker ${file} is missing, cannot be reached or belongs to another plan. Nothing was changed. If the repository was moved, "git worktree repair" there restores the way to it; otherwise the coordinating session has to look at the folder and write the marker again: ${content}`),
    exit: COPY_EXIT, data: { code: 'live-unmarked' },
  } });
}

/** Before a write: does the plan still have the key it is registered under? Another origin would mean another claim store. */
export function checkKey(live) {
  const key = planKey(live.plan);
  if (!key.ok) return key;
  return key.value === live.key ? ok(null) : err(`the live plan "${live.name}" is registered under another key than its repository gives now, probably because the address of origin changed. Nothing was done; set the address back, or have the coordinating session correct live.json`);
}

/**
 * The marker of a live copy: of the folder itself (`isOwn`), or of one in the same repository for the same plan. Found
 * without Git. A marker that the registry does not know means that live.json is lost or that IMPERIUM_PLAN_STATE_DIR names
 * another folder. When only the history marks the folder, nothing but `isOwn` is known.
 */
function markedLive(dir) {
  // The history stands in the folder itself, so it is seen even when the .git of the folder leads nowhere, as in a container
  // that holds only this folder. Git ignores it and nothing publishes it, so a checkout of the plan never has one.
  const byHistory = hasHistory(dir) ? { isOwn: true } : null;
  const at = repositoryAround(dir);
  if (!at) return byHistory;
  const own = readMarker(at.gitDir);
  if (own) return { ...own, isOwn: true };
  const inside = path.relative(at.top, fs.realpathSync.native(dir)).split(path.sep).join('/');
  const others = attempt(() => fs.readdirSync(path.join(at.commonDir, 'worktrees'))).value ?? [];
  return others.map((name) => readMarker(path.join(at.commonDir, 'worktrees', name))).find((m) => m && m.inside === inside) ?? byHistory;
}
const hasHistory = (dir) => fs.existsSync(path.join(dir, HISTORY_FILE));
const refuseUnregistered = (marker) => ({
  ...err(`this plan has a live copy${marker.plan ? ` (${marker.plan})` : ''}, but the registry in use does not know it. Nothing was changed. Set IMPERIUM_PLAN_STATE_DIR to the folder where it was registered, or have the coordinating session put the entry back into live.json${marker.file ? `; ${marker.file} holds it` : ''}`),
  exit: COPY_EXIT, data: { code: 'live-unregistered' },
});

/**
 * Find the plan a command means. `given` is @<name> or a folder. Returns { dir, live, copyOf, noWrites }: `live` is the
 * entry when the folder is the live copy; `copyOf` is the entry when it is another branch's copy of a plan that has a live
 * one; `noWrites` is the refusal for every write when it cannot be known what the folder is.
 */
export function locatePlan(env, given) {
  const plans = readRegistry(env);
  if (!plans.ok) return plans;
  const entries = Object.entries(plans.value).map(([key, p]) => ({ key, ...p }));
  if (given.startsWith('@')) {
    const named = entries.find((p) => p.name === given.slice(1));
    if (!named) return err(`no live plan is called ${given}${entries.length ? ` (known: ${entries.map((p) => `@${p.name}`).join(', ')})` : ''}`);
    const there = present(named);
    return there.ok ? ok({ dir: named.plan, live: named, copyOf: null, noWrites: there.value.noWrites }) : there;
  }
  const dir = path.resolve(given);
  const live = entries.find((p) => samePath(p.plan, dir));
  if (live) {
    const there = present(live);
    return there.ok ? ok({ dir, live, copyOf: null, noWrites: there.value.noWrites }) : there;
  }
  if (!fs.existsSync(dir)) return ok({ dir, live: null, copyOf: null });
  const key = entries.length ? planKey(dir) : ok(null);
  const marker = markedLive(dir);
  // The marker of a live copy in the same repository tells a branch copy even when Git gives no answer.
  const known = key.ok ? key.value : marker?.isOwn ? null : marker?.key;
  const copyOf = marker?.isOwn ? null : entries.find((p) => p.key === known) ?? null;
  const lost = copyOf ? null : marker;
  const noWrites = lost ? refuseUnregistered(lost) : copyOf || key.ok ? null : { ...err(`it cannot be told whether this is a branch's own copy of a live plan, so nothing was changed. ${key.error}`), exit: COPY_EXIT, data: { code: 'plan-unknown' } };
  return ok({ dir, live: null, copyOf, noWrites });
}

/** True when a file or folder to be written lies in a live copy, registered or marked. */
export function isInLive(env, target) {
  let at = path.resolve(target);
  while (!fs.existsSync(at) && path.dirname(at) !== at) at = path.dirname(at);
  const real = attempt(() => realPath(at)).value;
  for (let up = at; ; up = path.dirname(up)) {
    if (hasHistory(up)) return true;
    if (path.dirname(up) === up) break;
  }
  const plans = readRegistry(env);
  const around = repositoryAround(at);
  return Boolean(around && readMarker(around.gitDir)) || !plans.ok || Object.values(plans.value).some((p) => real === p.worktree || real?.startsWith(`${p.worktree}/`));
}

export const refuseCopy = (copyOf) => ({
  ...err(`this folder is a branch's own copy of the plan. Edits belong into the live plan @${copyOf.name} at ${copyOf.plan}; here you may only read. Nothing was changed`),
  exit: COPY_EXIT, data: { code: 'not-the-live-plan', live: { name: copyOf.name, plan: copyOf.plan } },
});

const NO_CLAIM = 'this folder holds no claim on a node. Here you may read the plan. If you were given a node, change to its worktree in the same command; otherwise ask the coordinating session to claim one for this folder';

/** The claim file of the worktree that holds `cwd`: { top, claim: { key, plan, node, token } }. There is no way to name another folder. */
export function readClaimFile(cwd) {
  const place = worktreeOf(cwd);
  if (!place.ok) return notAllowed(`the claim of this folder cannot be checked, so nothing was changed. ${place.error}`, { code: 'no-claim' });
  const at = place.value;
  const read = at && attempt(() => JSON.parse(fs.readFileSync(path.join(at.gitDir, CLAIM_FILE), 'utf8')));
  const claim = read?.ok ? read.value : null;
  if (claim?.format !== FORMAT || !['key', 'plan', 'node', 'token'].every((k) => isText(claim[k]))) return notAllowed(NO_CLAIM, { code: 'no-claim' });
  return ok({ top: at.top, claim });
}

/** The plan of a claim: the live copy if there is one by now, otherwise the folder it was claimed in. */
export function planOfClaim(env, claim) {
  const plans = readRegistry(env);
  if (!plans.ok) return plans;
  const entry = plans.value[claim.key];
  if (!entry) {
    const lost = fs.existsSync(claim.plan) ? markedLive(claim.plan) : null;
    return lost ? refuseUnregistered(lost) : ok({ dir: claim.plan, live: null, copyOf: null });
  }
  const there = present({ key: claim.key, ...entry });
  if (!there.ok) return there;
  const { plan, noWrites } = there.value;
  const same = noWrites ?? checkKey(plan);
  return same.ok ? ok({ dir: entry.plan, live: plan, copyOf: null }) : same;
}

export function writeClaimFile(gitDir, claim) {
  return attempt(() => {
    const file = path.join(gitDir, CLAIM_FILE);
    const temp = `${file}.${process.pid}.tmp`;
    fs.writeFileSync(temp, `${JSON.stringify({ format: FORMAT, ...claim }, null, 2)}\n`, { mode: 0o600 });
    fs.renameSync(temp, file);
  });
}

/** Kinds of network file system that Linux reports (NFS, SMB, CIFS, SMB2). */
const NETWORK_TYPES = new Set([0x6969, 0x517b, 0xff534d42, 0xfe534d42]);
/** True for a folder on another machine, where file times and locks cannot be trusted. Judged by its nearest existing parent. */
export function isNetworkPath(target) {
  if (/^[\\/]{2}[^\\/?.]/.test(target)) return true;
  let at = path.resolve(target);
  while (!fs.existsSync(at) && path.dirname(at) !== at) at = path.dirname(at);
  const real = attempt(() => fs.realpathSync.native(at));
  if (!real.ok) return true;
  if (/^\\\\(?:\?\\UNC\\|[^?.])/i.test(real.value)) return true;
  return process.platform === 'linux' && NETWORK_TYPES.has(attempt(() => fs.statfsSync(at).type).value);
}

const sparsePattern = (inside) => `/${inside.replace(/[\\*?[\]!#]/g, '\\$&')}/`;

/** Create and register the live copy of the plan in `source`. input: { name, dir, base } */
export function initLive(ctx, source, { name, dir, base }) {
  if (!name || !dir || !base) return usageErr('live init needs --plan <folder>, --name <name>, --dir <new folder> and --base <branch>');
  if (!NAME_RE.test(name)) return usageErr('--name takes 1 to 40 letters, digits, dashes, underscores and single dots, and does not end in .lock');
  if (isNetworkPath(dir)) return err(`${dir} is on another machine. File times and locks are not reliable there, so a live plan needs a local disk`);
  const target = path.resolve(dir);
  if (fs.existsSync(target)) return err(`${target} exists already; name a new folder`);
  const place = worktreeOf(source);
  if (!place.ok) return place;
  const at = place.value;
  if (!at) return err(`${source} is not in a Git repository`);
  const inside = path.posix.relative(at.top, realPath(source));
  if (!inside) return err('the plan is the whole repository; a live plan needs a folder of its own');
  const key = planKey(source);
  if (!key.ok) return key;
  const commit = [`refs/remotes/origin/${base}`, `refs/heads/${base}`].map((ref) => git(source, 'rev-parse', '--verify', '--quiet', `${ref}^{commit}`)).find((r) => r.ok && r.value);
  if (!commit) return err(`no branch ${base} here or on origin; fetch it first`);
  if (!git(source, 'cat-file', '-e', `${commit.value}:${inside}/plan.json`).ok) return err(`branch ${base} has no plan at ${inside}`);

  const folder = stateDir(ctx.env);
  const made = attempt(() => fs.mkdirSync(folder, { recursive: true, mode: 0o700 }));
  if (!made.ok) return made;
  return withLock(folder, () => {
    const plans = readRegistry(ctx.env);
    if (!plans.ok) return plans;
    const taken = Object.entries(plans.value).find(([k, p]) => k === key.value || p.name === name);
    if (taken) return err(taken[0] === key.value ? `this plan already has a live copy: @${taken[1].name} at ${taken[1].plan}` : `another live plan is called ${name}`);
    const added = git(source, 'worktree', 'add', '--detach', '--no-checkout', target, commit.value);
    if (!added.ok) return added;
    const steps = [
      () => git(target, 'sparse-checkout', 'set', '--no-cone', sparsePattern(inside)),
      () => git(target, 'checkout', '--detach', commit.value),
      () => git(target, 'worktree', 'lock', '--reason', `live plan ${name}`, target),
      () => excludeHistory(at.commonDir),
      () => {
        const plan = { name, worktree: realPath(target), plan: realPath(path.join(target, inside)), base };
        const own = worktreeOf(target);
        if (!own.ok) return own;
        const temp = `${registryFile(ctx.env)}.${process.pid}.tmp`;
        return attempt(() => {
          fs.writeFileSync(path.join(plan.plan, HISTORY_FILE), '', { flag: 'a' });
          fs.writeFileSync(path.join(own.value.gitDir, MARKER_FILE), markerText({ key: key.value, inside, ...plan }));
          fs.writeFileSync(temp, `${JSON.stringify({ format: FORMAT, plans: { ...plans.value, [key.value]: plan } }, null, 2)}\n`);
          fs.renameSync(temp, registryFile(ctx.env));
          return plan;
        });
      },
    ];
    let last;
    for (const step of steps) {
      last = step();
      if (last.ok) continue;
      git(source, 'worktree', 'unlock', target);
      git(source, 'worktree', 'remove', '--force', target);
      return last;
    }
    return ok({ ...last.value, commit: commit.value });
  }, { lockWaitMs: ctx.lockWaitMs, progress: ctx.progress });
}

/** Keep the history out of Git through the repository's own exclude file, which is never committed. */
function excludeHistory(commonDir) {
  return attempt(() => {
    const file = path.join(commonDir, 'info', 'exclude');
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const text = fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';
    if (!text.split(/\r?\n/).includes(HISTORY_FILE)) fs.writeFileSync(file, `${text}${text && !text.endsWith('\n') ? '\n' : ''}${HISTORY_FILE}\n`);
  });
}
