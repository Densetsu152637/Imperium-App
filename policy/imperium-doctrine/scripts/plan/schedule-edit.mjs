import { resolveExternal, scheduleWithLinks } from './external.mjs';
import { FOREST_SCHEMA_VERSION, requirementsOn } from './requirements.mjs';
import { settle } from './forest-ops.mjs';
import { err, ok } from './result.mjs';
import { introducedCycle } from './schedule.mjs';
import { editing, editNodeLocked, editPlanLocked } from './snapshot.mjs';
import { readPlanDoc, withLock } from './store.mjs';

/** Find a cycle that the edited snapshot creates, using a single read of locally available linked facts. */
export function scheduleEditProblem(ctx, before, after) {
  if (!requirementsOn(after.plan)) return null;
  const outside = resolveExternal(ctx, after.plan, after.nodes.values());
  return introducedCycle(scheduleWithLinks(ctx, before, outside), scheduleWithLinks(ctx, after, outside));
}

function checkEdit(ctx, edit) {
  return (after, before) => {
    const result = edit(after);
    if (!result.ok) return result;
    const forests = settle(before, after);
    if (!forests.ok) return forests;
    const cycle = scheduleEditProblem(ctx, before, after);
    if (cycle) return err(`that would make a cycle: ${cycle.message}; nothing was written`);
    const joins = forests.value;
    return joins.length ? ok({ ...result.value, text: [result.value.text, ...joins].join('\n'), data: { ...result.value.data, joins } }) : result;
  };
}

/** Apply a graph edit on a locked whole snapshot. Known facts are read once and never refreshed here. */
export function editingSchedule(ctx, edit, mode) {
  return editing(ctx, checkEdit(ctx, edit), mode);
}

/** A group change can create a typed cycle in schema 2. Preserve narrow schema 1 edits under the same lock. */
export function editingScheduleGroup(ctx, id, edit) {
  return withLock(ctx.dir, () => {
    const plan = readPlanDoc(ctx.dir);
    if (requirementsOn(plan) || plan?.schema === FOREST_SCHEMA_VERSION) return editPlanLocked(ctx, checkEdit(ctx, edit));
    return editNodeLocked(ctx, id, edit);
  }, ctx);
}
