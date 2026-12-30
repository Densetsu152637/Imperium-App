// Command boundaries for guarded edits. All comparisons and revision entries are inside the existing edit lock.
import { logRevision } from './ops.mjs';
import { hasForests } from './forest.mjs';
import { artifactRef, baseSchema, indexReferences, malformedRequirements, needsRequirementsSchema, parseRequirements, REQUIREMENTS_SCHEMA_VERSION, resolveProducer } from './requirements.mjs';
import { err, ok, usageErr } from './result.mjs';
import { editingSchedule } from './schedule-edit.mjs';
import { ID_RE } from './schema.mjs';
import { editing, reading } from './snapshot.mjs';

const shared = ['as', 'help', 'json', 'plan'];

function onlyFlags(flags, names) {
  const unexpected = Object.keys(flags).find((key) => ![...shared, ...names].includes(key));
  return unexpected ? usageErr(`--${unexpected} is not supported by this action`) : ok(null);
}

function oldValue(flags, replacement, { empty = false, same = false } = {}) {
  if (flags.expect?.length !== 1 || flags[replacement]?.length !== 1 || (!empty && !flags[replacement][0].trim())) {
    return usageErr(`give exactly one --expect <old value> and one --${replacement} <new value>`);
  }
  if (!same && flags.expect[0] === flags[replacement][0]) return usageErr('the new value must differ from --expect');
  return ok({ expected: flags.expect[0], text: flags[replacement][0] });
}

/** Read requirements for one newly appended check. The option never affects existing items. */
export function newCheckRequirements(flags) {
  if (flags.requires && (flags.accept?.length !== 1 || !flags.accept[0].trim())) {
    return usageErr('--requires on add or set needs exactly one non-empty --accept');
  }
  return parseRequirements(flags.requires, ID_RE);
}

function replaceCheck(state, id, number, edit, now) {
  const node = state.nodes.get(id);
  const item = node?.acceptance[number - 1];
  if (!item) return err(`${id} has no check ${number}`);
  if (node.status === 'done' || item.done || ['evidence', 'unmet', 'reported', 'checkoff'].some((key) => Object.hasOwn(item, key))) {
    return err(`${id} check ${number} has already been completed or judged; add a new item to record a different requirement`);
  }
  if (item.text !== edit.expected) return err(`${id} check ${number} does not match --expect; nothing was written`);
  if (edit.requires === undefined && malformedRequirements(item, ID_RE).length) return err(`${id} check ${number} has malformed requirements; supply corrected --requires`);
  const next = { ...item, text: edit.text, ...(edit.requires !== undefined && { requires: edit.requires }) };
  if (next.text === item.text && JSON.stringify(next.requires) === JSON.stringify(item.requires)) return usageErr('give different text or requirements');
  state.nodes.set(id, { ...node, acceptance: node.acceptance.with(number - 1, next) });
  if (edit.requires !== undefined) {
    const supported = needsRequirementsSchema(state.plan);
    if (!supported.ok) return supported;
  }
  logRevision(state, now, 'replace-check', `replaced ${id} check ${number}`, { node: id, check: number });
  return ok({ text: `replaced ${id} check ${number}`, data: { id, check: number } });
}

/** Replace exactly one unchecked, unjudged item under its node revision and previous text guard. */
export function replaceCheckCommand(ctx, [, id, check, ...rest], flags) {
  const allowed = onlyFlags(flags, ['if-node', 'if-revision', 'if-graph', 'expect', 'text', 'requires']);
  if (!allowed.ok) return allowed;
  const number = Number(check);
  if (!id || rest.length || !/^[1-9][0-9]*$/.test(check ?? '') || !Number.isSafeInteger(number)) {
    return usageErr('usage: replace-check <ID> <number> --if-node <revision> --expect <old text> --text <new text>');
  }
  const edit = oldValue(flags, 'text', { same: Boolean(flags.requires) });
  if (!edit.ok) return edit;
  const requires = parseRequirements(flags.requires, ID_RE);
  if (!requires.ok) return requires;
  return editingSchedule(ctx, (state) => replaceCheck(state, id, number, { ...edit.value, requires: requires.value }, ctx.now), 'repair-acceptance');
}

/** Update a gate title or group goal under the whole-plan revision and exact previous value. */
export function descriptionCommand(ctx, pos, flags) {
  const [kind, , id, ...rest] = pos;
  const field = kind === 'gate' ? 'title' : 'goal';
  const list = kind === 'gate' ? 'gates' : 'groups';
  const allowed = onlyFlags(flags, ['if-revision', 'expect', field]);
  if (!allowed.ok) return allowed;
  if (!id || rest.length || !ctx.expected) return usageErr(`usage: ${kind} set <ID> --if-revision <revision> --expect <old value> --${field} <new value>`);
  const edit = oldValue(flags, field, { empty: field === 'goal' });
  if (!edit.ok) return edit;
  return editing(ctx, (state) => {
    const index = state.plan[list].findIndex((item) => item.id === id);
    if (index < 0) return err(`no ${kind} ${id}`);
    const target = state.plan[list][index];
    if ((target[field] ?? '') !== edit.value.expected) return err(`${kind} ${id} ${field} does not match --expect; nothing was written`);
    state.plan[list] = state.plan[list].with(index, { ...target, [field]: edit.value.text });
    logRevision(state, ctx.now, `${kind}-set`, `updated ${kind} ${id} ${field}`);
    return ok({ text: `updated ${kind} ${id} ${field}`, data: { id, [field]: edit.value.text } });
  });
}

/** Show a group's current title and goal, or make a guarded goal correction. */
export function groupCommand(ctx, pos, flags) {
  const [, action, id, ...rest] = pos;
  if (action === 'set') return descriptionCommand(ctx, pos, flags);
  if (action !== 'show' || !id || rest.length) return usageErr('usage: group show|set <ID>');
  const allowed = onlyFlags(flags, ['if-revision']);
  if (!allowed.ok) return allowed;
  return reading(ctx, ({ plan }) => {
    const group = plan.groups.find((item) => item.id === id);
    return group ? ok({ text: `${group.id}: ${group.title}${group.goal ? `\n${group.goal}` : ''}`, data: group }) : err(`no group ${id}`);
  });
}

function editRegistry(state, action, ref, producer, name, now) {
  const records = state.plan.artifacts ?? [];
  const matches = records.filter((item) => item.artifact === ref.artifact && item.version === ref.version);
  if (action === 'register') {
    if (matches.length) return err(`artifact ${name} is already registered`);
    const resolution = resolveProducer(indexReferences(state.plan, state.nodes), producer);
    if (resolution.problem) return err(`cannot register ${name}: ${resolution.problem}`);
    const supported = needsRequirementsSchema(state.plan);
    if (!supported.ok) return supported;
    state.plan.artifacts = [...records, { ...ref, producer }];
  } else {
    if (matches.length !== 1 || matches[0].retired) return err(`artifact ${name} is missing, ambiguous or already retired`);
    state.plan.artifacts = records.map((item) => item === matches[0] ? { ...item, retired: true } : item);
  }
  logRevision(state, now, `artifact-${action}`, `${action === 'register' ? 'registered' : 'retired'} artifact ${name}`);
  return ok({ text: `artifact ${name}: ${action === 'register' ? 'registered' : 'retired'}`, data: { ...ref, action } });
}

/** Preview or perform the opt-in upgrade that makes required references visible to every compatible reader. */
export function migrateCommand(ctx, pos, flags) {
  const allowed = onlyFlags(flags, ['dry-run', 'if-revision']);
  if (!allowed.ok) return allowed;
  if (pos.length !== 1 || (!flags['dry-run'] && !ctx.expected)) {
    return usageErr('usage: migrate --dry-run | migrate --if-revision <revision>');
  }
  const change = (state) => {
    // A plan with forests keeps schema 3; its rules come from forestBase.
    const from = baseSchema(state.plan);
    const to = REQUIREMENTS_SCHEMA_VERSION;
    if (from === to) return ok({ text: `already at schema ${to}`, data: { from, to } });
    if (flags['dry-run']) return ok({ text: `would migrate plan from schema ${from} to ${to}`, data: { from, to } });
    state.plan[hasForests(state.plan) ? 'forestBase' : 'schema'] = to;
    logRevision(state, ctx.now, 'migrate', `migrated plan from schema ${from} to ${to}`);
    return ok({ text: `migrated plan from schema ${from} to ${to}`, data: { from, to } });
  };
  return flags['dry-run'] ? reading(ctx, change) : editing(ctx, change);
}

/** Register or retire an exact version under a whole-plan revision, or list the stored registry. */
export function artifactCommand(ctx, [, action, name, ...rest], flags) {
  const allowed = onlyFlags(flags, action === 'register' ? ['if-revision', 'producer'] : ['if-revision']);
  if (!allowed.ok) return allowed;
  if (action === 'list' && name === undefined) {
    return reading(ctx, ({ plan }) => {
      const data = plan.artifacts ?? [];
      return ok({ text: data.map((item) => `${item.artifact}@${item.version} <- ${item.producer}${item.retired ? ' (retired)' : ''}`).join('\n') || 'no artifacts', data });
    });
  }
  const ref = artifactRef(name);
  if (!['register', 'retire'].includes(action) || !ref || rest.length || !ctx.expected) {
    return usageErr('usage: artifact list | artifact register <name>@<version> --producer <ID> --if-revision <revision> | artifact retire <name>@<version> --if-revision <revision>');
  }
  const producer = flags.producer?.[0];
  if (action === 'register' && (flags.producer?.length !== 1 || !ID_RE.test(producer))) return usageErr('give exactly one --producer <ID>');
  return editingSchedule(ctx, (state) => editRegistry(state, action, ref, producer, name, ctx.now));
}
