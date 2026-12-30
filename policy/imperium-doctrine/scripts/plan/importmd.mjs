// plan import-md: read the node table (and, when present, the group list and node bodies) of a staged plan
// (the plan template of Imperium-Doctrine) into the data model. Line based: fences and headings around the
// table do not matter. Returns a Result of { title, groups: [{ id, title }], nodes: [node] }; nothing is written here.
import { err, ok } from './result.mjs';
import { looksExternal } from './external-ref.mjs';
import { GROUP_RE, ID_RE, REF_RE, STATUSES, newNode } from './schema.mjs';
import { normStatus } from './ops.mjs';

const cells = (line) => {
  const t = line.trim().replace(/^\|/, '').replace(/\|$/, '');
  return t.split(/(?<!\\)\|/).map((c) => c.replace(/\\\|/g, '|').trim());
};
const bare = (s) => s.replace(/[`*]/g, '').trim();
const empty = (s) => /^(|none|n\/a|\p{Pd})$/iu.test(bare(s));
const isSeparator = (line) => /^\s*\|[\s:|-]+\|?\s*$/.test(line);

/** `https://github.com/o/r/pull/7` and `o/r#7` become `o/r#7`; anything else is null. */
function prRef(tok) {
  const t = bare(tok);
  if (REF_RE.test(t)) return t;
  const m = /github\.com\/([^/\s]+)\/([^/\s]+)\/(?:pull|issues)\/(\d+)/.exec(t);
  return m ? `${m[1]}/${m[2]}#${m[3]}` : null;
}

function parseStatus(raw) {
  const text = bare(raw).replace(/\s*\(.*$/, '');
  const reason = (/\((.*)\)/.exec(bare(raw)) ?? [])[1] ?? '';
  const s = normStatus(text || 'pending');
  if (s === 'unrefined') return { status: 'pending', kind: 'unrefined', reason: '' };
  return STATUSES.includes(s) ? { status: s, kind: 'pr', reason: s === 'blocked' ? reason : '' } : null;
}

/** Parse plan Markdown text. */
export function parseStagedPlan(text) {
  const lines = String(text).replace(/^\p{Cf}/u, '').split(/\r?\n/);
  const errors = [];
  let title = '';
  const nodes = new Map();
  const memberOf = new Map();
  const groups = [];

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const h1 = /^#\s+(?:Plan:\s*)?(.+?)\s*$/.exec(line);
    if (h1 && !title) title = h1[1];
    // Node table: a header row naming ID and Status, a separator, then rows until a line that is not a table row.
    if (line.trim().startsWith('|') && isSeparator(lines[i + 1] ?? '')) {
      const head = cells(line).map((c) => bare(c).toLowerCase());
      const col = (...names) => head.findIndex((h) => names.includes(h));
      const [cId, cStatus, cDeps, cOwner, cPaths, cPr] = [col('id'), col('status'), col('depends on', 'depends'), col('owner'), col('paths'), col('pr', 'prs')];
      if (cId < 0 || cStatus < 0) continue;
      for (i += 2; i < lines.length && lines[i].trim().startsWith('|'); i++) {
        const row = cells(lines[i]);
        const id = bare(row[cId] ?? '');
        if (!id || id.includes('<')) continue;
        if (!ID_RE.test(id)) { errors.push(`row "${id}": not a valid node ID`); continue; }
        if (nodes.has(id)) { errors.push(`node ${id} appears twice in the table`); continue; }
        const st = parseStatus(row[cStatus] ?? '');
        if (!st) { errors.push(`${id}: unknown status "${row[cStatus]}"`); continue; }
        const depends = cDeps < 0 || empty(row[cDeps] ?? '') ? [] : bare(row[cDeps]).split(/\s*(?:,|;|\band\b)\s*/).filter(Boolean);
        const bad = depends.find((d) => !ID_RE.test(d) && !looksExternal(d, ID_RE));
        if (bad) { errors.push(`${id}: "${bad}" is not a dependency ID`); continue; }
        const paths = cPaths < 0 || empty(row[cPaths] ?? '') ? [] : row[cPaths].split(/<br\s*\/?>|,/i).map((p) => bare(p).replace(/\\/g, '/')).filter(Boolean);
        const prs = [];
        const extra = [];
        if (cPr >= 0 && !empty(row[cPr] ?? '')) {
          for (const tok of row[cPr].split(/[,\s]+/).filter(Boolean)) {
            const r = prRef(tok);
            if (r) prs.push(r);
            else extra.push(bare(tok));
          }
        }
        const owner = cOwner >= 0 ? bare(row[cOwner] ?? '') : '';
        const notes = [owner && !empty(owner) ? `Owner: ${owner}.` : '', extra.length ? `PR: ${extra.join(' ')}.` : ''].filter(Boolean).join('\n');
        nodes.set(id, newNode({ id, title: id, kind: st.kind, status: st.status, blockedReason: st.reason, depends, paths, prs, notes }));
      }
      i--;
      continue;
    }
    // Group list: bullets "- Group A: N1, N2" under a Groups heading.
    if (/^#{2,3}\s+Groups\b/i.test(line)) {
      for (let j = i + 1; j < lines.length && !/^#{1,3}\s/.test(lines[j]); j++) {
        const m = /^\s*[-*]\s+([^:]+):\s*(.+)$/.exec(lines[j]);
        if (!m) continue;
        const id = bare(m[1]);
        const members = bare(m[2]).split(/\s*[,;]\s*/).filter((x) => ID_RE.test(x));
        if (GROUP_RE.test(id) && members.length) {
          groups.push({ id, title: id });
          for (const x of members) memberOf.set(x, id);
        }
      }
    }
  }

  // Node bodies: "## Node N1: name" followed by "- Key: value" bullets (sub-bullets belong to the value above).
  for (let i = 0; i < lines.length; i++) {
    const h = /^#{2,4}\s+Node\s+(\S+?):\s*(.*?)\s*$/.exec(lines[i]);
    const node = h && nodes.get(h[1]);
    if (!node) continue;
    if (h[2] && !h[2].startsWith('<')) node.title = h[2];
    let key = '';
    const body = new Map();
    for (let j = i + 1; j < lines.length && !/^#{1,4}\s/.test(lines[j]); j++) {
      const top = /^[-*]\s+([A-Za-z][A-Za-z ]*):\s*(.*)$/.exec(lines[j]);
      if (top) { key = top[1].toLowerCase(); body.set(key, [top[2]]); } else if (key && /^\s+\S/.test(lines[j])) body.get(key).push(lines[j].trim().replace(/^[-*]\s+/, ''));
    }
    const pick = (k) => (body.get(k) ?? []).map((x) => x.trim()).filter(Boolean);
    const notes = [];
    if (pick('objective').length) notes.push(`Objective: ${pick('objective').join(' ')}`);
    for (const k of ['checklist', 'edge notes', 'outcome', 'handoff notes']) if (pick(k).length) notes.push(`${k[0].toUpperCase()}${k.slice(1)}: ${pick(k).join(' ')}`);
    if (notes.length) node.notes = [node.notes, ...notes].filter(Boolean).join('\n');
    node.acceptance = pick('acceptance checks').map((t) => ({ text: t, done: false, origin: node.id }));
    const aliasText = pick('aliases').join(' ');
    if (aliasText && !/if any|<|^none/i.test(aliasText)) {
      const toks = aliasText.split(/\s*[,;]\s*/).filter(Boolean);
      node.aliases = toks.filter((t) => ID_RE.test(t) && t !== node.id);
      const odd = toks.filter((t) => !ID_RE.test(t));
      if (odd.length) node.notes = [node.notes, `Aliases (unparsed): ${odd.join(', ')}`].filter(Boolean).join('\n');
    }
  }

  if (!nodes.size) errors.push('no node table found (a table whose header has ID and Status columns)');
  if (errors.length) return err(errors.slice(0, 5).join('; ') + (errors.length > 5 ? `; and ${errors.length - 5} more` : ''));
  for (const n of nodes.values()) n.group = memberOf.get(n.id) ?? 'default';
  if ([...nodes.values()].some((n) => n.group === 'default') && !groups.some((g) => g.id === 'default')) groups.push({ id: 'default', title: 'default' });
  return ok({ title: title || 'Imported plan', groups, nodes: [...nodes.values()] });
}
