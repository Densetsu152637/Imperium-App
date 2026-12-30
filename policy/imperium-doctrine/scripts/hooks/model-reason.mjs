// PreToolUse (Agent|Task, and Workflow for a reminder): a root dispatch names a model, and above the lowest tier of
// the host adapter's mapping the brief carries a `Model reason:` line. The check judges the form of that line only, never
// whether it is true. It runs inside pursue-policy.mjs, before any writer reservation. It guards cost, not safety, so
// its own failure lets the dispatch through (the caller reports that once per call).
import { readFileSync } from 'node:fs';
import { isSubagent, str } from './lib/hook-io.mjs';

export const HOST_FILE = new URL('../../hosts/claude-code/host.json', import.meta.url);
const TIER_ORDER = ['economy', 'specialist', 'frontier'];
const TRIGGERS = ['security boundary', 'public interface', 'concurrency', 'persistence', 'migration', 'irreversible operation',
  'invention', 'lower-tier attempt failed', 'owner order'];
const TRIGGER_RE = /\b(?:security boundar(?:y|ies)|public interfaces?|concurrency|persistence|migrations?|irreversible|invention|owner order|(?:attempts?|tier)(?: that)?(?: has| have)?(?: already)? failed|failed (?:lower-tier )?attempts?)\b/i;
const REASON_RE = /^[ \t]*(?:(?:[-*>]|\d+[.)]|#+)[ \t]*)?(?:\*\*)?Model reason(?:\*\*)?:(?:\*\*)?[ \t]*(\S.*)$/gim;
// Agent types that run on root's model unless one is named: Doctrine's own (floored by their `tier:` at most) and the
// host's general ones. Any other type may pin a model in its definition.
const NEEDS_MODEL = /^(?:|general-purpose|claude|explore|plan|doctrine[:-].*)$/i;
const OFF = new Set(['false', 'off', 'no', '0']);

/** On unless the plugin option modelCheck or DOCTRINE_MODEL_CHECK says false, off, no or 0. */
export const enabled = (env = process.env) => ![env.CLAUDE_PLUGIN_OPTION_MODELCHECK, env.DOCTRINE_MODEL_CHECK]
  .some((value) => OFF.has(String(value ?? '').trim().toLowerCase()));

/** { map: { tier: model }, tierOf(model) -> tier or '' } from the host adapter. Throws when the mapping is unusable. */
export function readTiers(file = HOST_FILE) {
  const { map, also = {} } = JSON.parse(readFileSync(file, 'utf8')).tiers;
  if (!TIER_ORDER.every((tier) => typeof map?.[tier] === 'string')) throw new Error('the host adapter has no tier map');
  const byModel = new Map([...TIER_ORDER.map((tier) => [map[tier], tier]), ...Object.entries(also)]);
  return { map, tierOf: (model) => byModel.get(model.toLowerCase().replace(/\[1m\]$/, '')) ?? '' };
}

/** The reasons a brief states; a pasted `<placeholder>` is not one. */
export const reasons = (brief) => [...str(brief).matchAll(REASON_RE)]
  .map((m) => m[1].trim()).filter((text) => !text.startsWith('<') && !/^\*+$/.test(text));

const deny = (text) => ({ deny: `DOCTRINE-DENY:model-reason: ${text}` });

function dispatch(args, tiers) {
  const type = str(args.subagent_type).trim();
  if (type === 'fork') return null;
  const { economy, specialist } = tiers.map;
  const model = str(args.model).trim();
  if (!model || model === 'inherit') {
    if (!NEEDS_MODEL.test(type)) return { note: `model-reason: ${type} may pin its own model, so this dispatch without one was not checked.` };
    return deny(`Name a model on this dispatch, starting at ${economy}. Above ${economy}, also add this line to the brief: Model reason: <why ${economy} cannot do it>`);
  }
  const tier = tiers.tierOf(model);
  if (!tier) return { note: `model-reason: ${model} is not in the host's tier mapping, so its reason was not checked.` };
  if (tier === 'economy') return null;
  const found = reasons(args.prompt);
  if (tier === 'specialist') {
    return found.length ? null : deny(`${model} is above Economy. Consider ${economy}, or add this line to the brief: Model reason: <why ${economy} cannot do it>`);
  }
  return found.some((text) => TRIGGER_RE.test(text)) ? null : deny(
    `${model} is Frontier. Consider ${specialist}, or add this line to the brief: Model reason: <${TRIGGERS.join(' | ')}> - <why ${specialist} cannot do it>`);
}

/** A workflow's agent() calls never reach this hook. Literal models in an inline script only earn a reminder. */
function workflow(args, tiers) {
  const script = str(args.script);
  const high = [...script.matchAll(/\bmodel\s*:\s*(['"`])([\w.[\]-]+)\1/g)]
    .filter((m) => ['specialist', 'frontier'].includes(tiers.tierOf(m[2])));
  if (high.length <= (script.match(/Model reason:/gi)?.length ?? 0)) return null;
  return { note: `model-reason: this workflow sets ${high.length} model(s) above Economy that no hook checks: each such agent() needs its own "Model reason:" line in the prompt or a comment.` };
}

/** { deny } to refuse, { note } to pass with a line of context, or null. */
export function check(input, env = process.env, file = HOST_FILE) {
  if (input.hook_event_name !== 'PreToolUse' || isSubagent(input) || !enabled(env)) return null;
  const tool = str(input.tool_name);
  if (tool !== 'Agent' && tool !== 'Task' && tool !== 'Workflow') return null;
  const args = input.tool_input ?? {};
  return tool === 'Workflow' ? workflow(args, readTiers(file)) : dispatch(args, readTiers(file));
}
