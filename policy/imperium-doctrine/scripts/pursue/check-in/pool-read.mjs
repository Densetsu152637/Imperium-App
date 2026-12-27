import { readOwnerOverrides } from '../../hooks/lib/owner-overrides.mjs';
import { LEDGER_SCHEMA, ledgerPath, MAX_HISTORICAL_SEED_BYTES, parseLedger, parseQuestions, questionsPath } from '../ledger.mjs';
import { err, ok, tryCatch } from '../result.mjs';
import { observed, readFile, readJson } from './files.mjs';
import { evaluatePool } from './pool.mjs';
import { readPoolPlan } from './pool-plan.mjs';
import { activePoolLedger } from './pool-policy.mjs';
import { isNodeId, POOL_MAX_AGE_MS, validPoolInput } from './pool-shape.mjs';

const MAX_QUESTIONS = 512;
const MAX_BLOCKS_PER_QUESTION = 100;
const MAX_ACTIVE_LEDGER_BYTES = 128 * 1024;

/** Read bounded local policy entries, dropping inactive and superseded decisions. */
export function readDecisionLedger(env) {
  const file = readFile(ledgerPath(env), MAX_ACTIVE_LEDGER_BYTES + MAX_HISTORICAL_SEED_BYTES);
  if (!file.ok) return file.error === 'missing' ? err('ledger missing') : file;
  const parsed = parseLedger(file.value.text, MAX_ACTIVE_LEDGER_BYTES);
  if (!parsed.ok) return parsed.error === 'over limit' ? parsed : err('invalid ledger');
  // An audit-only import does not satisfy the prerequisite for pool offers or follow-ups.
  if (parsed.value.length && parsed.value.every((entry) => entry.active === false)) return err('ledger missing');
  return activePoolLedger(parsed.value);
}

function readQuestionBlocks(env) {
  const file = readFile(questionsPath(env));
  if (!file.ok) return file.error === 'missing' ? err('question queue missing') : file;
  const parsed = parseQuestions(file.value.text, LEDGER_SCHEMA);
  if (!parsed.ok) return err('invalid question queue');
  const questions = parsed.value;
  if (questions.length > MAX_QUESTIONS) return err('over limit');
  const valid = questions.every(({ blocks }) => blocks.length <= MAX_BLOCKS_PER_QUESTION && blocks.every(isNodeId));
  if (!valid) return err('invalid question queue');
  return ok(new Set(questions.filter(({ state }) => state !== 'answered').flatMap(({ blocks }) => blocks)));
}

function readPolicies(env, data) {
  const stateEnv = { ...env, DOCTRINE_DATA_DIR: data };
  const ledger = readDecisionLedger(stateEnv);
  if (!ledger.ok) return ledger;
  const questions = readQuestionBlocks(stateEnv);
  if (!questions.ok) return questions;
  const overrides = tryCatch(() => readOwnerOverrides(stateEnv));
  if (!overrides.ok) return err('overrides unavailable');
  return ok({
    ledger: ledger.value, questions: questions.value, repoCap: overrides.value.implementers_per_repo,
  });
}

function loadFacts(input, now) {
  const record = readJson(input.poolJson);
  if (!record.ok) return record;
  const facts = record.value.value;
  if (!validPoolInput(facts, input)) return err('incomplete pool evidence');
  if (facts.observedAt > now || now - facts.observedAt > POOL_MAX_AGE_MS) return err('stale input');
  return ok(facts);
}

/** Observe optional root facts and local decision state. Only fixed, bounded output reaches the snapshot. */
export function readPool(input, env, goal, clock) {
  if (!input.poolJson) return err('no input');
  if (goal.reason || !['not done', 'not run'].includes(goal.value?.verdict)) return err('active goal unavailable');
  const facts = loadFacts(input, clock());
  if (!facts.ok) return facts;
  const policy = readPolicies(env, input.data);
  if (!policy.ok) return policy;
  const plan = readPoolPlan(facts.value.plan);
  if (!plan.ok) return plan;
  const pool = evaluatePool(facts.value, plan.value, policy.value);
  if (!pool.ok) return pool;
  const finished = clock();
  if (finished < facts.value.observedAt || finished - facts.value.observedAt > POOL_MAX_AGE_MS) return err('stale input');
  return observed(pool.value, facts.value.observedAt);
}
