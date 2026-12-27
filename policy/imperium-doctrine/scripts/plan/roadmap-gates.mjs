import { bodyContent } from './roadmap-markdown.mjs';
import { err, ok, uniqSorted } from './result.mjs';

function readInputs(id, checklist) {
  const ordinary = checklist.find(({ text }) => text.startsWith('every input is done: '));
  if (ordinary) return ok(ordinary.text.slice('every input is done: '.length).split(/,\s*/));
  return err('gate ' + id + ': missing or unrecognised input checklist');
}

function gateTargets(id, definition) {
  if (definition === 'must hold for the group to roll up as done (no node depends on it).') return ok([]);
  const match = /^must hold before (.+) can start\.$/.exec(definition);
  return match ? ok(match[1].split(/,\s*/)) : err('gate ' + id + ': invalid target declaration');
}

function gateRecord(section, byId, aliases, gateIds) {
  const [, id, history, definition] = section.match;
  const body = bodyContent(section.lines, id);
  if (!body.ok) return body;
  const inputs = readInputs(id, body.value.acceptance);
  if (!inputs.ok) return inputs;
  const targets = gateTargets(id, definition);
  if (!targets.ok) return targets;
  const nodes = [];
  const dependsOnNodes = [];
  const dependsOnGates = [];
  const downstreamGates = [];
  for (const token of inputs.value) {
    const gate = /^gate (\S+)$/.exec(token)?.[1];
    if (gate && gateIds.has(gate)) {
      dependsOnGates.push(gate);
      continue;
    }
    const named = /^(\S+)(?: \(node (\S+)\))?$/.exec(token);
    const canonical = aliases.get(named?.[1]) ?? named?.[1];
    if (!byId.has(canonical) || (named[2] && named[2] !== canonical)) return err('gate ' + id + ': invalid input ' + token);
    dependsOnNodes.push(canonical);
  }
  for (const token of targets.value) {
    const target = token.replace(/^gate /, '');
    if (gateIds.has(target)) downstreamGates.push(target);
    else if (byId.has(target) && token === target) nodes.push(target);
    else return err('gate ' + id + ': invalid target ' + token);
  }
  return ok({
    id, title: id, open: body.value.acceptance.some(({ done }) => !done), groups: [], nodes: uniqSorted(nodes),
    dependsOnNodes: uniqSorted(dependsOnNodes), dependsOnGates: uniqSorted(dependsOnGates), downstreamGates,
    rollupGroups: targets.value.length ? [] : [section.group],
    group: section.group, definition, history, sourceLine: section.line, ...body.value,
  });
}

/** Translate join gates without changing any authoritative node dependency. */
export function compileGates(sections, nodes) {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const aliases = new Map(nodes.flatMap((node) => node.aliases.map((alias) => [alias, node.id])));
  const ids = new Set(sections.map((section) => section.match[1]));
  if (ids.size !== sections.length) return err('duplicate gate ID');
  const gates = [];
  for (const section of sections) {
    const result = gateRecord(section, byId, aliases, ids);
    if (!result.ok) return result;
    gates.push(result.value);
  }
  // Gate descriptions and checklists can state the same prerequisite in either direction.
  return ok(gates.map(({ downstreamGates, ...gate }) => ({
    ...gate,
    dependsOnGates: uniqSorted([...gate.dependsOnGates, ...gates.filter((other) => other.downstreamGates.includes(gate.id)).map((other) => other.id)]),
  })));
}
