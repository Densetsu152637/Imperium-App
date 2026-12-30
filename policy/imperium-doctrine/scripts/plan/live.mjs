// One live copy of a plan that every worktree and every host edits, and how a command finds it.
//   registry    <state folder>/live.json: plan key -> { name, worktree, plan, base }
//   marker      plan-live.json in the private Git folder of the live copy, so that a lost registry does not turn the live
//               plan into an ordinary one without roles
//   history     .plan.history.jsonl in the plan folder is there from the start, and marks it even when its .git leads nowhere
//   claim file  plan-claim.json in the private Git folder of the claimed worktree, so it can never be committed
// A live copy can be a detached sparse worktree or a graph in the primary checkout on main.
import fs from 'node:fs';
import path from 'node:path';
import { activeClaims } from './claims.mjs';
import { git, realPath, repositoryAround, worktreeOf } from './git.mjs';
import { HISTORY_FILE } from './history.mjs';
import { compareCutover, isPrimary, matchesPrimaryMarker, primaryLocation, PRIMARY_BASE, PRIMARY_BRANCH, PRIMARY_MARKER_FORMAT, PRIMARY_MODE, validPrimaryEntry, verifyPrimaryBaseline } from './live-primary.mjs';
import { attempt, err, ok, usageErr } from './result.mjs';
import { notAllowed } from './rights.mjs';
import { planKey, stateDir, withStore } from './state.mjs';
import { holdLock, withLock } from './store.mjs';

/** Exit code when a command would write to a branch's own copy of a plan that has a live one. */
const COPY_EXIT = 6;
const FORMAT = 1;
// The name becomes part of a branch name, so Git's rules for these apply too.
const NAME_RE = /^(?!.*\.\.)(?!.*\.lock$)[A-Za-z0-9](?:[A-Za-z0-9._-]{0,38}[A-Za-z0-9_-])?$/;
const CLAIM_FILE = 'plan-claim.json';
const MARKER_FILE = 'plan-live.json';
const RETIRED_MARKER_FORMAT = 3;
const ENTRY_FIELDS = ['name', 'worktree', 'plan', 'base', 'mode', 'branch', 'auditBase'];
const registryFile = (env) => path.join(stateDir(env), 'live.json');
const isText = (v) => typeof v === 'string' && v !== '';

/** The registered live plans: { <key>: { name, worktree, plan, base } }. A registry that cannot be read is an error. */
export function readRegistry(env) {
  const file = registryFile(env);
  if (!fs.existsSync(file)) return ok({});
  const read = attempt(() => JSON.parse(fs.readFileSync(file, 'utf8')));
  const plans = read.ok && read.value?.format === FORMAT ? read.value.plans : null;
  const isSound = plans && typeof plans === 'object' && !Array.isArray(plans) && Object.values(plans).every((p) =>
    p && ['name', 'worktree', 'plan', 'base'].every((k) => isText(p[k])) &&
    (p.mode === undefined || (isPrimary(p) && validPrimaryEntry(p))));
  return isSound ? ok(plans) : err(`the registry of live plans ${file} cannot be read by this version; nothing was done`);
}

const samePath = (a, b) => attempt(() => realPath(a) === realPath(b)).value === true;
const spelling = (file) => process.platform === 'win32' ? path.resolve(file).toLowerCase() : path.resolve(file);
const markerText = (fields) => `${JSON.stringify({ format: FORMAT, ...fields })}\n`;
const readMarker = (gitDir) => {
  const file = path.join(gitDir, MARKER_FILE);
  if (!fs.existsSync(file)) return null;
  const read = attempt(() => JSON.parse(fs.readFileSync(file, 'utf8')));
  const fields = read.ok && read.value && typeof read.value === 'object' ? read.value : {};
  // Legacy readers see the marker but require the absent key to authorize writes.
  const usesPlanKey = [PRIMARY_MARKER_FORMAT, RETIRED_MARKER_FORMAT].includes(fields.format);
  return { ...fields, file, ...(usesPlanKey ? { key: fields.planKey } : {}) };
};

/**
 * A registered live plan that is there: { plan, noWrites }. noWrites is the refusal for every write when nothing in the
 * folder says that it is the plan that was registered.
 */
function present(plan) {
  if (!fs.existsSync(path.join(plan.plan, 'plan.json'))) return err(`the live plan "${plan.name}" is registered at ${plan.plan}, but no plan is there. Nothing was done; the coordinating session has to restore it`);
  if (isPrimary(plan)) {
    const primary = primaryLocation(plan.plan);
    if (primary.ok && matchesPrimaryMarker(plan, readMarker(primary.value.gitDir), primary.value)) return ok({ plan, noWrites: null });
    const why = primary.ok ? 'the marker does not match the registered plan, primary checkout and branch' : primary.error;
    return ok({ plan, noWrites: {
      ...err(`the live plan "${plan.name}" can only be read: ${why}. Nothing was changed`),
      exit: COPY_EXIT, data: { code: 'live-unmarked' },
    } });
  }
  const at = repositoryAround(plan.plan);
  const marker = at && readMarker(at.gitDir);
  const primary = at && readMarker(at.commonDir);
  if (marker?.format === RETIRED_MARKER_FORMAT || (primary?.format === PRIMARY_MARKER_FORMAT && primary.key === plan.key)) {
    return ok({ plan, noWrites: refusal('the registry points to a retired live plan. Restore the current primary registration or finish the interrupted cutover', 'live-retired') });
  }
  if (marker?.format === FORMAT && marker.key === plan.key) return ok({ plan, noWrites: null });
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

/** Recheck an already resolved location under the plan lock, before recovery or edits. */
export function revalidatePlace(env, place) {
  if (!place.live) {
    const current = locatePlan(env, place.dir);
    if (!current.ok) return current;
    const { live, copyOf, noWrites } = current.value;
    if (noWrites) return noWrites;
    if (isPrimary(copyOf)) return refuseCopy(copyOf);
    return live ? refusal('the plan registration changed while waiting for the plan lock; retry the command', 'live-changed') : ok(null);
  }
  const plans = readRegistry(env);
  if (!plans.ok) return plans;
  const entry = plans.value[place.live.key];
  if (!entry || !ENTRY_FIELDS.every((field) => entry[field] === place.live[field])) {
    return refusal('the plan registration changed while waiting for the plan lock; retry the command', 'live-changed');
  }
  const current = present(place.live);
  if (!current.ok) return current;
  return current.value.noWrites ?? (isPrimary(place.live) ? checkKey(place.live) : ok(null));
}

function refusal(message, code) {
  return { ...err(`${message}. Nothing was changed`), exit: COPY_EXIT, data: { code } };
}

function existingParent(dir) {
  let at = dir;
  while (!fs.existsSync(at) && path.dirname(at) !== at) at = path.dirname(at);
  return at;
}

/**
 * The marker of a live copy: of the folder itself (`isOwn`), or of one in the same repository for the same plan. Found
 * without Git. A marker that the registry does not know means that live.json is lost or that IMPERIUM_PLAN_STATE_DIR names
 * another folder. When only the history marks the folder, nothing but `isOwn` is known.
 */
function markedLive(dir, nested = false) {
  // The history also protects loose copies outside Git.
  const byHistory = hasHistory(dir) ? { isOwn: true } : null;
  const existing = existingParent(dir);
  const at = repositoryAround(existing);
  if (!at) return byHistory;
  const full = path.resolve(realPath(existing), path.relative(existing, dir));
  const inside = path.relative(at.top, full).split(path.sep).join('/');
  const matches = (marker) => isText(marker.inside) && (marker.inside === inside || (nested && inside.startsWith(`${marker.inside}/`)));
  const primary = readMarker(at.commonDir);
  const primaryCopy = primary?.format === PRIMARY_MARKER_FORMAT && matches(primary);
  const own = at.gitDir === at.commonDir ? primary : readMarker(at.gitDir);
  if (own && (own.format !== PRIMARY_MARKER_FORMAT || matches(own))) {
    return { ...own, isOwn: true, primaryCopy: primaryCopy || own.format === RETIRED_MARKER_FORMAT };
  }
  if (primaryCopy) return { ...primary, primaryCopy };
  const others = attempt(() => fs.readdirSync(path.join(at.commonDir, 'worktrees'))).value ?? [];
  const linked = others.map((name) => readMarker(path.join(at.commonDir, 'worktrees', name))).filter((m) => m && matches(m));
  const retired = linked.find((m) => m.format === RETIRED_MARKER_FORMAT);
  return retired ? { ...retired, primaryCopy: true } : linked[0] ?? byHistory;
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
  const entries = Object.entries(plans.value).map(([key, p]) => ({ ...p, key }));
  if (given.startsWith('@')) {
    const named = entries.find((p) => p.name === given.slice(1));
    if (!named) return err(`no live plan is called ${given}${entries.length ? ` (known: ${entries.map((p) => `@${p.name}`).join(', ')})` : ''}`);
    const there = present(named);
    return there.ok ? ok({ dir: named.plan, live: named, copyOf: null, noWrites: there.value.noWrites }) : there;
  }
  const dir = path.resolve(given);
  const live = entries.find((p) => spelling(p.plan) === spelling(dir) || samePath(p.plan, dir));
  if (live) {
    const there = present(live);
    return there.ok ? ok({ dir: live.plan, live, copyOf: null, noWrites: there.value.noWrites }) : there;
  }
  const marker = markedLive(dir);
  if (!fs.existsSync(dir) && !marker) return ok({ dir, live: null, copyOf: null });
  const key = entries.length && fs.existsSync(dir) ? planKey(dir) : ok(null);
  // The marker of a live copy in the same repository tells a branch copy even when Git gives no answer.
  const known = key.ok ? key.value : marker?.isOwn ? null : marker?.key;
  const copyOf = entries.find((p) => p.key === known && (!(marker?.isOwn || marker?.primaryCopy) || isPrimary(p))) ?? null;
  const lost = copyOf ? null : marker;
  const noWrites = lost ? refuseUnregistered(lost) : copyOf || key.ok ? null : { ...err(`it cannot be told whether this is a branch's own copy of a live plan, so nothing was changed. ${key.error}`), exit: COPY_EXIT, data: { code: 'plan-unknown' } };
  return ok({ dir, live: null, copyOf, noWrites });
}

/** True when a file or folder to be written lies in a live copy, registered or marked. */
export function isInLive(env, target, { primaryOnly = false } = {}) {
  const dir = path.resolve(target);
  const at = existingParent(dir);
  const real = attempt(() => path.posix.join(realPath(at), path.relative(at, dir).split(path.sep).join('/'))).value;
  if (!primaryOnly) {
    for (let up = at; ; up = path.dirname(up)) {
      if (hasHistory(up)) return true;
      if (path.dirname(up) === up) break;
    }
  }
  const marker = markedLive(dir, true);
  if (marker && (!primaryOnly || marker.primaryCopy)) return true;
  const plans = readRegistry(env);
  if (!plans.ok) return !primaryOnly;
  return Object.values(plans.value).some((p) => {
    if (primaryOnly && !isPrimary(p)) return false;
    const protectedDir = isPrimary(p) ? p.plan : p.worktree;
    return real === protectedDir || real?.startsWith(`${protectedDir}/`);
  });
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
  return ok({ top: at.top, claim, linked: at.gitDir !== at.commonDir });
}

/** The plan of a claim: the live copy if there is one by now, otherwise the folder it was claimed in. */
export function planOfClaim(env, claim) {
  const plans = readRegistry(env);
  if (!plans.ok) return plans;
  const entry = plans.value[claim.key];
  if (!entry) {
    const lost = markedLive(claim.plan);
    return lost ? refuseUnregistered(lost) : ok({ dir: claim.plan, live: null, copyOf: null });
  }
  const there = present({ ...entry, key: claim.key });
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
          writeRegistry(ctx.env, temp, { ...plans.value, [key.value]: plan });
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


function writeRegistry(env, temp, plans) {
  fs.writeFileSync(temp, `${JSON.stringify({ format: FORMAT, plans }, null, 2)}\n`, { mode: 0o600 });
  try {
    fs.renameSync(temp, registryFile(env));
  } finally {
    fs.rmSync(temp, { force: true });
  }
}

function writeMarker(gitDir, content, replace) {
  const file = path.join(gitDir, MARKER_FILE);
  const temp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(temp, `${JSON.stringify(content)}\n`, { mode: 0o600 });
  try {
    if (replace) fs.renameSync(temp, file);
    else fs.linkSync(temp, file);
  } finally {
    fs.rmSync(temp, { force: true });
  }
}

function cutoverMarkers(entry, source, at, old) {
  const primary = readMarker(at.gitDir);
  if (primary && !matchesPrimaryMarker(entry, primary, at)) return err('the primary checkout already holds a different or unreadable live plan marker');
  const marker = readMarker(old.gitDir);
  const { key, ...fields } = source;
  if (marker?.key !== key || marker.inside !== at.inside || !ENTRY_FIELDS.every((name) => marker[name] === fields[name])) {
    return err('the registered detached source needs its original or matching retired live plan marker');
  }
  if (marker.format === FORMAT) return ok({ primary, retired: false });
  if (marker.format === RETIRED_MARKER_FORMAT && marker.primaryPlan === at.plan && marker.primaryAuditBase === entry.auditBase) {
    return ok({ primary, retired: true });
  }
  return err('the retired marker names a different primary location or audit baseline');
}

function savePrimary(ctx, entry, source, at, old, plans) {
  const markers = cutoverMarkers(entry, source, at, old);
  if (!markers.ok) return markers;
  const ignored = excludeHistory(at.commonDir);
  if (!ignored.ok) return ignored;
  const { key, ...plan } = entry;
  const original = Object.fromEntries(['name', 'worktree', 'plan', 'base'].map((name) => [name, source[name]]));
  return attempt(() => {
    // Each interruption leaves at most one writable copy. Legacy clients cannot use a retired marker.
    if (!markers.value.retired) writeMarker(old.gitDir, {
      format: RETIRED_MARKER_FORMAT, planKey: key, inside: at.inside, ...original,
      primaryPlan: at.plan, primaryAuditBase: entry.auditBase,
    }, true);
    if (!markers.value.primary) writeMarker(at.gitDir, { format: PRIMARY_MARKER_FORMAT, planKey: key, inside: at.inside, ...plan }, false);
    writeRegistry(ctx.env, `${registryFile(ctx.env)}.${process.pid}.tmp`, { ...plans, [key]: plan });
    return plan;
  });
}

function eligibleClaims(env, key) {
  return withStore(env, key, (db) => {
    const blockers = activeClaims(db).filter(({ worktree }) => {
      const current = worktreeOf(worktree);
      const at = current.value;
      return !current.ok || !at || at.top !== worktree || at.gitDir === at.commonDir;
    }).map(({ node }) => node);
    return blockers.length ? {
      ...err(`primary registration requires active claims in linked worktrees. Resolve the claims for ${blockers.join(', ')} before moving the plan`),
      data: { code: 'primary-claim-worktree', nodes: blockers },
    } : ok(null);
  });
}

function switchToPrimary(ctx, at, source, plans) {
  const old = worktreeOf(source.plan);
  if (!old.ok) return old;
  if (!old.value || old.value.gitDir === old.value.commonDir || old.value.commonDir !== at.commonDir || old.value.top !== source.worktree) {
    return err('the registered source must be a linked worktree of the same repository');
  }
  const branch = git(source.worktree, 'symbolic-ref', '--quiet', 'HEAD');
  if (branch.ok || branch.status !== 1) return err('the registered source must have a detached HEAD');
  const baseline = git(source.worktree, 'rev-parse', '--verify', 'HEAD^{commit}');
  if (!baseline.ok) return baseline;
  const same = compareCutover(source.plan, at.plan);
  if (!same.ok) return same;
  const eligible = eligibleClaims(ctx.env, source.key);
  if (!eligible.ok) return eligible;
  const committed = verifyPrimaryBaseline(at, same.value);
  if (!committed.ok) return committed;
  return savePrimary(ctx, {
    key: source.key, name: source.name, worktree: at.top, plan: at.plan,
    base: PRIMARY_BASE, mode: PRIMARY_MODE, branch: PRIMARY_BRANCH, auditBase: baseline.value,
  }, source, at, old.value, plans);
}

function registerAtPrimary(ctx, at, key, name) {
  const plans = readRegistry(ctx.env);
  if (!plans.ok) return plans;
  const source = { ...plans.value[key], key };
  if (source.name !== name) return err(`no live plan @${name} with the same origin and plan path is registered`);
  if (isPrimary(source)) {
    if (source.plan !== at.plan) return err(`@${name} is already registered at another primary checkout`);
    const there = revalidatePlace(ctx.env, { live: source });
    return there.ok ? ok(plans.value[key]) : there;
  }
  const sameKey = checkKey(source);
  if (!sameKey.ok) return sameKey;
  const opts = { ...ctx, keepTransaction: true };
  const publishLock = path.join(stateDir(ctx.env), `${key}.publish.lock`);
  return holdLock(publishLock, () => withLock(source.plan, () => withLock(at.plan, () => {
    const current = primaryLocation(at.plan);
    return current.ok ? switchToPrimary(ctx, current.value, source, plans.value) : current;
  }, opts), opts), { lockWaitMs: ctx.lockWaitMs ?? 1000, progress: ctx.progress });
}

/** Register a staged primary graph with the same key, leaving source, claims and history intact. */
export function registerPrimary(ctx, name) {
  if (!name || !NAME_RE.test(name)) return usageErr('live register-primary needs --name <existing live plan name>');
  if (isNetworkPath(ctx.dir)) return err('a primary live plan needs a local disk');
  const at = primaryLocation(ctx.dir);
  if (!at.ok) return at;
  const key = planKey(at.value.plan);
  if (!key.ok) return key;
  const folder = stateDir(ctx.env);
  if (!fs.existsSync(folder)) return err(`no live plan @${name} is registered in the current state directory`);
  return withLock(folder, () => registerAtPrimary(ctx, at.value, key.value, name), { lockWaitMs: ctx.lockWaitMs, progress: ctx.progress });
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
