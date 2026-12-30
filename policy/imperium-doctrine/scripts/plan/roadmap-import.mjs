import { looksExternal } from './external-ref.mjs';
import { blocks, bodyContent, githubRef, numberedLines, proseIds, pullRequests, rowStatus, tableRows } from './roadmap-markdown.mjs';
import { err, ok } from './result.mjs';
import { GROUP_RE, ID_RE, KINDS, newNode } from './schema.mjs';
import { compileGates } from './roadmap-gates.mjs';

const TABLE_COLUMNS = ['ID', 'Kind', 'Status', 'PR', 'Depends on', 'Owner', 'Paths'];
const MOVE_COLUMNS = ['ID', 'Issue', 'Status when moved', 'PR'];
const SIZE_BY_CLASS = { a: 'minor-set', b: 'few-medium', c: 'large' };

/** Recognise an ecosystem roadmap without treating an ordinary template's node table as one. */
export const isEcosystemRoadmap = (text) => /^## Node table\s*$/m.test(text) && /^### Group:/m.test(text);

function readGroup(section) {
  const header = section.lines.find(({ text }) => text.startsWith('- Group ID:'));
  const definition = /^- Group ID: \x60([^\x60]+)\x60\. Goal: (.+)$/.exec(header?.text ?? '');
  if (!definition || !GROUP_RE.test(definition[1])) return err('invalid group definition at line ' + section.line);
  const rollup = section.lines.find(({ text }) => text.startsWith('- Rollup: '));
  const group = {
    id: definition[1], title: section.match[1], goal: definition[2],
    ...(rollup ? { sourceRollup: rollup.text.slice('- Rollup: '.length) } : {}),
  };
  const rows = tableRows(section.lines, TABLE_COLUMNS);
  if (!rows.ok) return err(group.id + ': ' + rows.error);
  const gates = blocks(section.lines, /^- Gate (\S+) (\(.*\)): (.+)$/);
  const gateHeaders = section.lines.filter(({ text }) => text.startsWith('- Gate '));
  if (gateHeaders.length !== gates.length) return err(group.id + ': malformed gate heading');
  // Gate text ends before the next top-level group field or the group's node table.
  const groupGates = gates.map((gate) => {
    const tableStart = gate.lines.findIndex(({ text }) => text.startsWith('|'));
    return { ...gate, group: group.id, lines: tableStart < 0 ? gate.lines : gate.lines.slice(0, tableStart) };
  });
  return ok({ group, rows: rows.value, gates: groupGates });
}

function readNode(tableRow, body, group, sourceRef) {
  const [id, kind, statusText, prText, depText, owner, pathText] = tableRow.cells;
  if (!ID_RE.test(id) || !KINDS.includes(kind)) return err('invalid node ID or kind at line ' + tableRow.line);
  if (!body) return err(id + ': missing PR node body');
  const status = rowStatus(statusText);
  if (!status.ok) return err(id + ': ' + status.error);
  const prs = pullRequests(prText);
  if (!prs.ok) return err(id + ': ' + prs.error);
  const depends = /^(?:—|none)?$/.test(depText) ? [] : depText.split(/,\s*/);
  if (depends.some((dep) => !ID_RE.test(dep) && !looksExternal(dep, ID_RE)) || depends.length !== new Set(depends).size) return err(id + ': invalid or repeated dependency');
  const title = /^- Title: (.+)\. Kind: \S+\. Status: .*\. PR: .*\.?$/.exec(body.lines.find(({ text }) => text.startsWith('- Title: '))?.text ?? '');
  if (!title) return err(id + ': missing title metadata at line ' + body.line);
  const content = bodyContent(body.lines, id);
  if (!content.ok) return content;
  const aliases = body.lines.flatMap(({ text }) => {
    const match = /^- (?:Aliases|Absorbed IDs without a revision 10\.17 row): (.+)$/.exec(text);
    return match ? proseIds(match[1]) : [];
  });
  if (aliases.some((alias) => !ID_RE.test(alias))) return err(id + ': invalid alias');
  const paths = [...pathText.matchAll(/\x60([A-Za-z-]+:[^\x60]+)\x60/g)].map(([, scopedPath]) => scopedPath);
  const repos = [...new Set([...paths.map((value) => value.split(':')[0]), ...prs.value.map((ref) => ref.split('#')[0])])];
  const issues = [...content.value.notes.matchAll(/^- After (\S+#\d+)\b/gm)].map(([, ref]) => githubRef(ref));
  if (issues.includes(null)) return err(id + ': unrecognised issue reference');
  const { qualifier } = status.value;
  const securityReason = qualifier.split(',').map((value) => value.trim()).filter((value) => /^security-(?:critical|relevant)$/.test(value)).join(', ');
  const sizeClass = /^- Merged in revision \S+ \([^\n]+size class \(([abc])\)\)/m.exec(content.value.notes)?.[1];
  const size = SIZE_BY_CLASS[sizeClass] ?? (/^- New in revision .*? Size: one large feature\./m.test(content.value.notes) ? 'large' : null);
  return ok(newNode({
    id, title: title[1], kind, group, owner, status: status.value.status, blockedReason: status.value.status === 'blocked' ? qualifier : '',
    size, security: Boolean(securityReason), securityReason, prs: prs.value, issues, depends, paths, repos, aliases, ...content.value,
    source: { ref: sourceRef, rowLine: tableRow.line, bodyLine: body.line, status: statusText, paths: pathText },
  }));
}

function readMoves(section, sourceRef) {
  if (!section) return ok([]);
  const rows = tableRows(section.lines, MOVE_COLUMNS);
  if (!rows.ok) return rows;
  const bodies = blocks(section.lines, /^### (\S+): (.+)$/);
  const moves = [];
  for (const row of rows.value) {
    const [id, issue, status, pr] = row.cells;
    const body = bodies.find((entry) => entry.match[1] === id);
    const ref = githubRef(issue);
    const prs = pullRequests(pr);
    if (!ID_RE.test(id) || !body || !ref || !rowStatus(status).ok || !prs.ok) return err('invalid issue move at line ' + row.line);
    const content = bodyContent(body.lines, id);
    if (!content.ok) return content;
    const aliases = [...new Set(content.value.acceptance.map(({ origin }) => origin).filter((origin) => origin !== id))];
    moves.push({ id, title: body.match[2], ref, status, prs: prs.value, aliases, ...content.value,
      source: { ref: sourceRef, rowLine: row.line, bodyLine: body.line, status } });
  }
  return bodies.length === moves.length ? ok(moves) : err('issue moves and issue bodies differ');
}

function checkAliasMap(text, nodes, gates, moves) {
  const rows = tableRows(numberedLines(text), ['Old ID', 'Revision 11.0 target', 'Group', 'Revision 10.17 status', 'Revision 10.17 depends on']);
  if (!rows.ok) return rows;
  const current = new Map([
    ...nodes.flatMap((node) => [node.id, ...node.aliases].map((id) => [id, node.id])),
    ...gates.map((gate) => [gate.id, 'gate ' + gate.id]),
    ...moves.flatMap((move) => [move.id, ...move.aliases].map((id) => [id, move.ref])),
  ]);
  const used = new Set();
  for (const { cells: [id, link] } of rows.value) {
    const target = githubRef(link.replace(/^issue /, '')) ?? /^\[([^\]]+)\]\(/.exec(link)?.[1] ?? /^gate \S+/.exec(link)?.[0];
    if (used.has(id) || !target || current.get(id) !== target) return err('alias map disagrees with the roadmap for ' + id + ' -> ' + link);
    used.add(id);
  }
  return ok(used.size);
}

function roadmapNodes(groups, bodySection, sourceRef) {
  const bodies = blocks(bodySection.lines, /^#{3,4} (?:PR node (\S+)|Bodies:.*)$/).filter((body) => body.match[1]);
  const byId = new Map(bodies.map((body) => [body.match[1], body]));
  if (byId.size !== bodies.length) return err('duplicate PR node body');
  const nodes = [];
  for (const { group, rows } of groups) {
    for (const row of rows) {
      const node = readNode(row, byId.get(row.cells[0]), group.id, sourceRef);
      if (!node.ok) return node;
      byId.delete(node.value.id);
      nodes.push(node.value);
    }
  }
  return byId.size ? err('PR node bodies without a row: ' + [...byId.keys()].join(', ')) : ok(nodes);
}

function checkDeclaredCounts(line, { nodes, gates }) {
  const summary = /(\d+) nodes, (\d+) edges and (\d+) gates \(revision ([\d.]+)\)/.exec(line ?? '');
  if (!summary) return err('missing node table counts and roadmap revision');
  const expected = summary.slice(1, 4).map(Number);
  const observed = [nodes.length, nodes.reduce((total, node) => total + node.depends.length, 0), gates.length];
  return observed.every((count, index) => count === expected[index])
    ? ok(summary[4])
    : err('roadmap declares ' + expected.join('/') + ' nodes/edges/gates; read ' + observed.join('/'));
}

/** Convert the ecosystem roadmap's authoritative sections, with provenance for the remaining historical prose. */
export function parseEcosystemRoadmap(text, { sourceRef = 'ecosystem-roadmap.md', aliasMap } = {}) {
  const lines = numberedLines(text);
  const sections = blocks(lines, /^## (.+)$/);
  const table = sections.find((section) => section.match[1].trim() === 'Node table');
  const body = sections.find((section) => section.match[1].trim() === 'PR node bodies');
  if (!table || !body) return err('ecosystem roadmap needs Node table and PR node bodies sections');
  const groups = [];
  const groupSections = blocks(table.lines, /^### (?:Group: (.+)|.*)$/).filter((section) => section.match[1]);
  for (const section of groupSections) {
    const result = readGroup(section);
    if (!result.ok) return result;
    groups.push(result.value);
  }
  const nodes = roadmapNodes(groups, body, sourceRef);
  if (!nodes.ok) return nodes;
  const gates = compileGates(groups.flatMap((group) => group.gates), nodes.value);
  if (!gates.ok) return gates;
  const moves = readMoves(sections.find((section) => section.match[1] === 'Moved to GitHub issues'), sourceRef);
  if (!moves.ok) return moves;
  const revision = checkDeclaredCounts(table.lines.find(({ text }) => text.includes('Single authoritative store'))?.text, { nodes: nodes.value, gates: gates.value });
  if (!revision.ok) return revision;
  const checked = aliasMap === undefined ? ok(null) : checkAliasMap(aliasMap, nodes.value, gates.value, moves.value);
  if (!checked.ok) return checked;
  return ok({
    title: /^# (?:Plan: )?(.+)$/.exec(lines[0]?.text)?.[1] ?? 'Imported ecosystem roadmap',
    groups: groups.map(({ group }) => group), nodes: nodes.value, gates: gates.value, moves: moves.value,
    source: { ref: sourceRef, revision: revision.value, ...(checked.value === null ? {} : { historicalIdsVerified: checked.value }) },
  });
}
