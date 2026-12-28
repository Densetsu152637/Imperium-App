import { ID_RE } from '../../plan/schema.mjs';
import { isObject } from '../result.mjs';
import { isId, isPathId, isTimestamp, localPath } from './files.mjs';

const REPOSITORY = /^[a-z\d](?:[a-z\d-]{0,38})\/[a-z\d_.-]{1,100}$/;
const PR_NUMBER = /^[1-9]\d{0,15}$/;
const WORKER_STAGES = ['pending', 'active', 'resuming', 'waiting', 'idle'];
const CLASSES = ['feature', 'maintenance'];
const PR_STATES = ['open', 'merged', 'closed'];
const PR_ROLES = ['author', 'critic', 'train-implementer'];

/** Maximum age of dispatch evidence at collection and report. */
export const POOL_MAX_AGE_MS = 120_000;
/** SHA-256 revision of a supported plan directory. */
export const isRevision = (value) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
/** Graph ID, drawn from the actual planner grammar. */
export const isNodeId = (value) => typeof value === 'string' && ID_RE.test(value);

const isRepo = (value) => typeof value === 'string' && REPOSITORY.test(value) && !/\/\.{1,2}$/.test(value);
const isPlanRepo = (value) => isRepo(value) || isId(value);
const isRelPath = (value) => typeof value === 'string' && value.length <= 240 &&
  (value === '.' || value.split('/').every((segment) => /^[a-z\d._-]+$/.test(segment) && isPathId(segment)));
const isCap = (value) => value === null || (Number.isSafeInteger(value) && value >= 0);
const isBool = (value) => typeof value === 'boolean';

// The pool facts and persisted snapshots already have byte limits at their read boundaries.
function uniqueRows(rows, valid, key) {
  return Array.isArray(rows) &&
    rows.every(valid) && new Set(rows.map(key)).size === rows.length;
}

function isPrId(value) {
  if (typeof value !== 'string') return false;
  const [repo, number, extra] = value.split('#');
  return extra === undefined && isRepo(repo) && PR_NUMBER.test(number ?? '') && Number.isSafeInteger(Number(number));
}

function isWriteSet(rows) {
  return uniqueRows(rows, (row) => isRepo(row?.repo) && isRelPath(row.path), (row) => row.repo + ':' + row.path);
}

function isAssignment(value) {
  return isId(value?.profile) && isId(value.model);
}

function isCandidate(row) {
  return isNodeId(row?.node) && CLASSES.includes(row.class) && isAssignment(row) &&
    isWriteSet(row.writes) && row.writes.length > 0 && (row.pr === null || isPrId(row.pr));
}

function isPrJoin(row) {
  if (row.stage === 'idle') {
    return isPrId(row.pr) && PR_ROLES.includes(row.prRole) && row.poolSlot === false &&
      row.wait === null && row.writes.length === 0;
  }
  if (row.pr === null) return row.prRole === null;
  if (!isPrId(row.pr) || !PR_ROLES.includes(row.prRole)) return false;
  return row.prRole === 'critic' ? row.writes.length === 0 : row.writes.length > 0;
}

function isWorker(row) {
  return isId(row?.id) && isId(row.parent) && WORKER_STAGES.includes(row.stage) && isBool(row.poolSlot) &&
    (row.wait === null || (row.wait === 'ci-only' && row.stage === 'waiting')) &&
    (row.node === null || isNodeId(row.node)) && isWriteSet(row.writes) && isPrJoin(row);
}

function isPull(row) {
  if (!isPrId(row?.id) || !PR_STATES.includes(row.state) || !isBool(row.train) || !isWriteSet(row.writes)) return false;
  if (row.state !== 'open') return row.ci === 'other' && row.catchUp === 'clear' && row.writes.length === 0;
  const repo = row.id.split('#')[0];
  return ['pending', 'other'].includes(row.ci) && ['needed', 'clear'].includes(row.catchUp) &&
    row.writes.length > 0 && row.writes.every((write) => write.repo === repo);
}

function isLocal(row) {
  return isId(row?.environment) && uniqueRows(row.locks, isId, (id) => id);
}

function isEligibility(row) {
  return isNodeId(row?.node) && isPathId(row.slot) && isAssignment(row) && isBool(row.available) && ['claude', 'other'].includes(row.provider) &&
    (row.local === null || isLocal(row.local));
}

/** Tuple identity shared by candidate and current eligibility facts. */
export const assignmentKey = (row) => row.node + ':' + row.profile + '/' + row.model;

function isPlan(value) {
  return Boolean(localPath(value?.directory)) && value.authorized === true && isRevision(value.revision) &&
    uniqueRows(value.repos, (row) => isPlanRepo(row?.name) && isRepo(row.repo), (row) => row.name.toLowerCase()) &&
    uniqueRows(value.candidates, isCandidate, (row) => row.node);
}

function isPool(value) {
  return isId(value?.host) && isCap(value.cap) && isCap(value.writerCap) &&
    uniqueRows(value.eligible, isEligibility, assignmentKey) &&
    (value.claudeUsagePct === null || (
      Number.isFinite(value.claudeUsagePct) && value.claudeUsagePct >= 0 && value.claudeUsagePct <= 100
    ));
}

/** Validate the bounded root observation before following any filesystem references. */
export function validPoolInput(value, input) {
  return isObject(value) && value.schema === 'doctrine-pursue-pool/1' && value.complete === true &&
    value.session === input.session && input.goal !== undefined && value.goal?.id === input.goal && value.goal.active === true &&
    isTimestamp(value.observedAt) && isPlan(value.plan) && isPool(value.pool) &&
    uniqueRows(value.workers, isWorker, (row) => row.id) && uniqueRows(value.pulls, isPull, (row) => row.id) &&
    uniqueRows(value.coveredRepos, isRepo, (repo) => repo) && scopeCovered(value);
}

function scopeCovered(facts) {
  const covered = new Set(facts.coveredRepos);
  const writers = [...facts.plan.candidates, ...facts.workers];
  return writers.every(({ writes }) => writes.every(({ repo }) => covered.has(repo))) &&
    facts.pulls.every(({ id }) => covered.has(id.split('#')[0]));
}

/** Fixed verdict explanations permitted in persisted observations. */
export const POOL_PROPOSALS = {
  'question': 'an unanswered owner question blocks this node',
  'policy': 'applicable pool policy needs an owner decision',
  'review': 'the required review must be marked done',
  'catch-up': 'open pull requests need attention first',
  'eligibility': 'current host, profile or model eligibility needs confirmation',
  'pr-worker': 'reconcile or reuse the existing pull request implementer',
  'pr-idle-worker': 'verify renewed admission before reusing the idle pull request implementer',
  'node-worker': 'reconcile or reuse the existing node writer',
  'pr-unstaffed': 'no pull request implementer observed. Check existing ownership and reservations before appointing one',
  'pr-selection': 'confirm which open pull request needs catch-up work',
  'node-ownership': 'reconcile the current node writers before assigning work',
  'scope': 'confirm the node write scope against the pinned plan',
};

/** Validate the bounded, sanitized shape rendered from a saved snapshot. */
export function validPoolSnapshot(value) {
  return isRevision(value?.revision) && isId(value.host) && isCap(value.free) && uniqueRows(value.offers, (row) => {
      if (!isNodeId(row?.node)) return false;
      if (row.kind === 'dispatch') return isAssignment(row);
      return row.kind === 'propose' && Object.hasOwn(POOL_PROPOSALS, row.reason);
    }, (row) => row.node) && (value.free === null || value.offers.length <= value.free) && uniqueRows(value.followUps, isFollowUp, (row) => row.node);
}

function isFollowUp(row) {
  if (!isNodeId(row?.node)) return false;
  if (['node-worker', 'pr-worker', 'pr-idle-worker'].includes(row.reason)) return isId(row.worker);
  return row.worker === null && ['pr-unstaffed', 'pr-selection', 'node-ownership'].includes(row.reason);
}
