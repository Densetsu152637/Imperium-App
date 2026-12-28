// Rule 16 of the docs checker: the built-in workflow scripts (workflows/*.js). The host reads each script's `meta`
// without running it, so meta must be a pure literal; phase titles must match the phase() calls; every agentType must
// name a plugin agent; the script must compile as an async body and stay inside the script API (no import, require
// or clock and random calls, which break resume); plugin.json `workflows` must list exactly these scripts.
// DCT-ORIGWF/1 adds: every agent() call passes `model` (or spreads a same-file helper that returns one); the header
// comment declares `class` and `nesting`; a stage prompt names no root-only skill; a fix stage (label `fix...`) or a
// gate stage (label `gate...`) carries a task ID in one of the two usage-report forms.
import { Script } from 'node:vm';
import { CONFIG } from './config.mjs';
import { LINK_RE, body, stripFencedCode } from './markdown.mjs';

const COMMAND_FILE = /^commands\/([a-z0-9-]+)\.md$/;
const COMMAND_INVOCATION = /(?:^|[\s`"'([{>])(?:\*{1,3}|_{1,3})?\/doctrine:([a-z0-9]+(?:-[a-z0-9]+)*)(?=$|[^\w/-]|_{1,3}(?![\w/-]))/g;

const META_HEAD = /^export const meta = \{/;

/** A parse failure at a character offset. */
class LiteralError extends Error {
  constructor(msg, at) { super(msg); this.at = at; }
}

/**
 * Parse a JavaScript literal (object, array, string, number, true, false, null) starting at `src[i]`, accepting only
 * pure literal syntax: no identifiers as values, calls, spreads, computed keys or template interpolation.
 * @returns {{ value: unknown, end: number }} the value and the offset after it
 */
export function parseLiteral(src, i = 0) {
  const ws = (k) => {
    for (;;) {
      while (k < src.length && /\s/.test(src[k])) k++;
      if (src.startsWith('//', k)) { while (k < src.length && src[k] !== '\n') k++; continue; }
      if (src.startsWith('/*', k)) { const e = src.indexOf('*/', k + 2); if (e < 0) throw new LiteralError('unclosed comment', k); k = e + 2; continue; }
      return k;
    }
  };
  const str = (k) => {
    const q = src[k];
    let out = '';
    let j = k + 1;
    while (j < src.length && src[j] !== q) {
      if (q === '`' && src.startsWith('${', j)) throw new LiteralError('template interpolation is not a literal', j);
      if (src[j] === '\\') { out += JSON.parse(`"${src[j + 1] === "'" || src[j + 1] === '`' ? src[j + 1] : src.slice(j, j + 2)}"`); j += 2; continue; }
      if (src[j] === '\n' && q !== '`') throw new LiteralError('newline in string', j);
      out += src[j++];
    }
    if (j >= src.length) throw new LiteralError('unclosed string', k);
    return { value: out, end: j + 1 };
  };
  const value = (k) => {
    k = ws(k);
    const c = src[k];
    if (c === '{') return object(k);
    if (c === '[') return array(k);
    if (c === "'" || c === '"' || c === '`') return str(k);
    const num = /^-?\d+(?:\.\d+)?(?:e[+-]?\d+)?/i.exec(src.slice(k));
    if (num) return { value: Number(num[0]), end: k + num[0].length };
    for (const [w, v] of [['true', true], ['false', false], ['null', null]]) {
      if (src.startsWith(w, k) && !/[\w$]/.test(src[k + w.length] ?? '')) return { value: v, end: k + w.length };
    }
    if (src.startsWith('...', k)) throw new LiteralError('spread is not a literal', k);
    const id = /^[A-Za-z_$][\w$]*/.exec(src.slice(k));
    throw new LiteralError(id ? `\`${id[0]}\` is a variable or call, not a literal` : `unexpected \`${c ?? 'end of input'}\``, k);
  };
  const array = (k) => {
    const out = [];
    k = ws(k + 1);
    while (src[k] !== ']') {
      const v = value(k);
      out.push(v.value);
      k = ws(v.end);
      if (src[k] === ',') k = ws(k + 1);
      else if (src[k] !== ']') throw new LiteralError('expected `,` or `]`', k);
    }
    return { value: out, end: k + 1 };
  };
  const object = (k) => {
    const out = {};
    k = ws(k + 1);
    while (src[k] !== '}') {
      let key;
      if (src[k] === "'" || src[k] === '"') { const s = str(k); key = s.value; k = s.end; } else {
        const id = /^[A-Za-z_$][\w$]*/.exec(src.slice(k));
        if (!id) throw new LiteralError(src.startsWith('...', k) ? 'spread is not a literal' : src[k] === '[' ? 'computed key is not a literal' : 'expected a key', k);
        key = id[0];
        k += key.length;
      }
      k = ws(k);
      if (src[k] !== ':') throw new LiteralError(`key \`${key}\` needs \`: value\` (shorthand is a variable)`, k);
      const v = value(k + 1);
      out[key] = v.value;
      k = ws(v.end);
      if (src[k] === ',') k = ws(k + 1);
      else if (src[k] !== '}') throw new LiteralError('expected `,` or `}`', k);
    }
    return { value: out, end: k + 1 };
  };
  return value(i);
}

/** 1-based line of an offset. */
const lineAt = (src, at) => src.slice(0, at).split('\n').length;

/** Every phase title the script names: phase('T') calls and `phase: 'T'` agent options, with lines. */
export function phaseUses(src) {
  const uses = [];
  for (const m of src.matchAll(/\bphase\(\s*(['"`])([^'"`$]*)\1\s*\)|\bphase:\s*(['"`])([^'"`$]*)\3/g)) {
    uses.push({ title: m[2] ?? m[4], line: lineAt(src, m.index) });
  }
  return uses;
}

/** Index just after the string, template or comment that starts at `i`, or -1 when none starts there. */
function skipTrivia(src, i) {
  const c = src[i];
  if (c === '"' || c === "'") return skipQuoted(src, i);
  if (c === '`') return skipTemplate(src, i);
  if (c === '/' && src[i + 1] === '/') { const e = src.indexOf('\n', i); return e < 0 ? src.length : e; }
  if (c === '/' && src[i + 1] === '*') { const e = src.indexOf('*/', i + 2); return e < 0 ? src.length : e + 2; }
  return -1;
}

/** Index just after a quoted string that starts at `i`. */
function skipQuoted(src, i) {
  const q = src[i];
  let j = i + 1;
  while (j < src.length && src[j] !== q) j += src[j] === '\\' ? 2 : 1;
  return Math.min(j + 1, src.length);
}

/** Index just after a template literal that starts at `i`; `${...}` expressions may nest templates. */
function skipTemplate(src, i) {
  let j = i + 1;
  while (j < src.length && src[j] !== '`') {
    if (src[j] === '\\') j += 2;
    else if (src[j] === '$' && src[j + 1] === '{') j = skipBraces(src, j + 2);
    else j++;
  }
  return Math.min(j + 1, src.length);
}

/** Index just after the `}` that closes a `${` expression whose body starts at `i`. */
function skipBraces(src, i) {
  let depth = 1;
  let j = i;
  while (j < src.length) {
    const t = skipTrivia(src, j);
    if (t >= 0) { j = t; continue; }
    if (src[j] === '{') depth++;
    else if (src[j] === '}' && --depth === 0) return j + 1;
    j++;
  }
  return src.length;
}

/** Index just after the `)` that closes the `(` at `open`, skipping strings, templates and comments. */
function closeParen(src, open) {
  let depth = 0;
  let j = open;
  while (j < src.length) {
    const t = skipTrivia(src, j);
    if (t >= 0) { j = t; continue; }
    if (src[j] === '(') depth++;
    else if (src[j] === ')' && --depth === 0) return j + 1;
    j++;
  }
  return src.length;
}

/** The source with comments blanked and every string or template body replaced by "", so only code remains. */
function codeOnly(src) {
  let out = '';
  let i = 0;
  while (i < src.length) {
    const t = skipTrivia(src, i);
    if (t >= 0) { out += src[i] === '/' ? ' ' : '""'; i = t; continue; }
    out += src[i++];
  }
  return out;
}

/** Every agent( call in the code, with its offset and its full text (callee through the closing parenthesis). */
export function agentCalls(src) {
  const out = [];
  let i = 0;
  while (i < src.length) {
    const t = skipTrivia(src, i);
    if (t >= 0) { i = t; continue; }
    if (src.startsWith('agent(', i) && !/[\w$.]/.test(src[i - 1] ?? '')) {
      const open = i + 5;
      out.push({ at: i, text: src.slice(i, closeParen(src, open)) });
      i = open + 1;
      continue;
    }
    i++;
  }
  return out;
}

/** Whether a same-file helper (`const name = ...` or `function name(`) sets a `model` key, so a spread of it is a model. */
function helperSetsModel(code, name) {
  const at = code.search(new RegExp(`(?:const|let|var|function)\\s+${name}\\b`));
  return at >= 0 && /\bmodel\s*:/.test(code.slice(at, at + 400));
}

/** The header comment of a workflow script: the block comment that names the built-in workflow. */
function headerOf(src) {
  const at = src.indexOf('Imperium Doctrine built-in workflow');
  if (at < 0) return null;
  return src.slice(src.lastIndexOf('/*', at), src.indexOf('*/', at));
}

/** Task-ID forms of the usage report (dispatch skill): a fix stage `<node>/fix-r<N>`, a gate `<node>/gate-<plan|impl>-r<N>`. */
const TASK_FIX = /\/fix-r\$\{/;
const TASK_GATE = /\/gate-(?:plan|impl)-r\$\{/;
const ROOT_ONLY_SKILL = /\b(?:implementation-planning|review-gates|git-publication)\b|\bdoctrine:(?:recovery|dispatch)\b/;

/** DCT-ORIGWF/1 contract problems of one script, as [line, message]: models, header, prompts and task IDs. */
export function contractProblems(src) {
  const out = [];
  const add = (at, msg) => out.push([lineAt(src, at), msg]);
  const header = headerOf(src);
  if (header === null) out.push([1, 'the header comment must name the built-in workflow (Imperium Doctrine built-in workflow)']);
  else {
    if (!/\bclass:\s*(?:procedure|feature swarm)\b/i.test(header)) out.push([1, 'the header must declare `class: procedure` or `class: feature swarm`']);
    if (!/\bnesting:/i.test(header)) out.push([1, 'the header must declare `nesting:`']);
  }
  const code = codeOnly(src);
  for (const call of agentCalls(src)) {
    const codeText = codeOnly(call.text);
    const spread = /\.\.\.\s*([A-Za-z_$][\w$]*)\s*\(/.exec(codeText);
    const modelKey = /(?:^|[\s,{(])model\s*[,:}]/.test(codeText);
    if (!modelKey && !(spread && helperSetsModel(code, spread[1]))) add(call.at, 'every agent() call must pass `model` (a stage model, not an inherited one)');
    const label = /\blabel:\s*['"`]([^'"`]*)/.exec(call.text)?.[1] ?? '';
    const taskId = /\btaskId:\s*(`[^`]*`|'[^']*'|"[^"]*"|[^,}\n]+)/.exec(call.text)?.[1] ?? '';
    if (/^fix\b/.test(label) && !TASK_FIX.test(taskId)) add(call.at, 'a fix stage must pass `taskId` as `<node>/fix-r<N>` (usage-report form)');
    if (/^gate\b/.test(label) && !TASK_GATE.test(taskId)) add(call.at, 'a gate stage must pass `taskId` as `<node>/gate-<plan|impl>-r<N>` (usage-report form)');
    if (ROOT_ONLY_SKILL.test(call.text)) add(call.at, 'a stage prompt must not name a root-only skill (subagents are denied them); state the rule in the brief');
  }
  return out;
}

/** Problems of one workflow script's text, as [line, message]; `agents` is the set of plugin agent names. */
export function workflowProblems(file, src, agents) {
  const out = [];
  const add = (line, msg) => out.push([line, msg]);
  if (!META_HEAD.test(src)) return [[1, 'a workflow script must begin with `export const meta = {`']];
  let meta;
  try {
    const p = parseLiteral(src, 'export const meta = '.length);
    meta = p.value;
  } catch (e) {
    return [[lineAt(src, e.at ?? 0), `meta is not a pure literal: ${e.message}`]];
  }
  const stem = file.replace(/^.*\//, '').replace(/\.js$/, '');
  if (meta.name !== stem) add(1, `meta.name "${meta.name}" must equal the file stem "${stem}"`);
  for (const k of ['description', 'whenToUse']) {
    if (typeof meta[k] !== 'string' || !meta[k].trim() || meta[k].includes('\n')) add(1, `meta.${k} must be a one-line string`);
  }
  const titles = Array.isArray(meta.phases) ? meta.phases.map((p) => p?.title) : [];
  if (!titles.length || titles.some((t) => typeof t !== 'string' || !t)) add(1, 'meta.phases must list { title, detail } entries');
  const used = phaseUses(src);
  for (const u of used) if (!titles.includes(u.title)) add(u.line, `phase "${u.title}" is not in meta.phases`);
  for (const t of titles) if (!used.some((u) => u.title === t)) add(1, `meta phase "${t}" has no phase() call or phase option`);
  if (/\bphase\(\s*[^'"`\s)]/.test(src)) add(lineAt(src, src.search(/\bphase\(\s*[^'"`\s)]/)), 'phase() needs a literal title');
  for (const [line, msg] of contractProblems(src)) add(line, msg);
  // agentType is a string literal, or a ternary whose two results are string literals; each names a plugin agent.
  for (const m of src.matchAll(/\bagentType:\s*([^,}\n]+)/g)) {
    const line = lineAt(src, m.index);
    const expr = m[1].trim();
    const one = /^'([^'$]*)'$/.exec(expr);
    const tern = /^[^?']+\?\s*'([^'$]*)'\s*:\s*'([^'$]*)'$/.exec(expr);
    const names = one ? [one[1]] : tern ? [tern[1], tern[2]] : null;
    if (!names) { add(line, "agentType must be a 'doctrine:<agent>' literal or a ternary of two such literals"); continue; }
    for (const n of names) {
      const a = /^doctrine:([a-z0-9-]+)$/.exec(n);
      if (!a) add(line, `agentType "${n}" must be a doctrine:<agent> type`);
      else if (!agents.has(a[1])) add(line, `agentType "${n}": no ${CONFIG.agentsDir}/${a[1]}.md`);
    }
  }
  for (const [re, what] of [[/^\s*import\s/m, 'import'], [/\bimport\(/, 'import()'], [/\brequire\(/, 'require()'], [/\bDate\.now\(/, 'Date.now()'], [/\bMath\.random\(/, 'Math.random()'], [/\bnew Date\(\s*\)/, 'new Date()']]) {
    const at = src.search(re);
    if (at >= 0) add(lineAt(src, at), `${what} is not available to workflow scripts`);
  }
  try {
    new Script(`(async () => {\n${src.replace(META_HEAD, 'const meta = {')}\n})`, { filename: file });
  } catch (e) {
    add(1, `does not compile as a workflow body: ${e.message}`);
  }
  return out;
}

function checkCommandReferences(repo, scripts) {
  const commandFiles = repo.files.filter((file) => COMMAND_FILE.test(file));
  const known = new Set([
    ...commandFiles.map((file) => COMMAND_FILE.exec(file)[1]),
    ...scripts.map((file) => file.slice(CONFIG.workflowScriptsDir.length + 1, -3)),
    ...repo.skills.keys(),
  ]);
  for (const file of commandFiles) {
    const text = repo.read(file);
    const lines = stripFencedCode(body(text));
    const offset = text.split('\n').length - lines.length;
    lines.forEach((line, index) => {
      if (/^ {0,3}\[[^\]]+\]:/.test(line)) return;
      const prose = line.replace(LINK_RE, (link) => link.slice(0, link.indexOf('](') + 1));
      for (const [, command] of prose.matchAll(COMMAND_INVOCATION)) {
        if (!known.has(command)) repo.add('error', file, offset + index + 1, `unknown Doctrine command \`/doctrine:${command}\``);
      }
    });
  }
}

/** Rule 16: every workflows/*.js script, and the plugin manifest's `workflows` list. */
export function checkWorkflowScripts(repo) {
  const scripts = repo.files.filter((f) => new RegExp(`^${CONFIG.workflowScriptsDir}/[^/]+\\.js$`).test(f)).sort();
  const agents = new Set(repo.files.filter((f) => new RegExp(`^${CONFIG.agentsDir}/[^/]+\\.md$`).test(f)).map((f) => f.slice(CONFIG.agentsDir.length + 1, -3)));
  for (const f of scripts) for (const [line, msg] of workflowProblems(f, repo.read(f), agents)) repo.add('error', f, line, msg);
  checkCommandReferences(repo, scripts);
  const manifest = '.claude-plugin/plugin.json';
  if (!repo.has(manifest)) return;
  let listed;
  try { listed = JSON.parse(repo.read(manifest)).workflows; } catch { return; }
  if (!scripts.length && (listed === undefined || (Array.isArray(listed) && !listed.length))) return;
  const want = scripts.map((f) => `./${f}`);
  if (!Array.isArray(listed) || listed.length !== want.length || want.some((w, i) => listed.slice().sort()[i] !== w)) {
    repo.add('error', manifest, 1, `\`workflows\` must list exactly the workflow scripts: ${JSON.stringify(want)}`);
  }
}
