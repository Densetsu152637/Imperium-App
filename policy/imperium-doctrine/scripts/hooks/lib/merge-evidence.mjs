import fs from 'node:fs';
import path from 'node:path';
import { readOwnerOverrides } from './owner-overrides.mjs';

// The `merge_evidence` setting (skill git-publication, Merge evidence): the strictest of the project's lines, the user's
// plugin option and the user's owner-override line; the default when none is set. Unknown or unreadable counts as strict.
export const VALUES = ['local-proof', 'hosted-ci'];
const STRICT = 'hosted-ci';
const PROJECT_FILES = ['AGENTS.md', 'CLAUDE.md'];

/** The values of the standalone `merge_evidence:` lines at the project root, fenced examples excluded. */
function projectValues(cwd) {
  let root = path.resolve(cwd);
  while (!fs.existsSync(path.join(root, '.git'))) {
    if (path.dirname(root) === root) { root = path.resolve(cwd); break; }
    root = path.dirname(root);
  }
  const found = [];
  for (const name of PROJECT_FILES) {
    let text;
    try {
      text = fs.readFileSync(path.join(root, name), 'utf8');
    } catch (error) {
      if (error.code === 'ENOENT') continue;
      throw error;
    }
    const lines = text.replace(/^\uFEFF/, '').replace(/^(```|~~~)[\s\S]*?^\1/gm, '').split(/\r?\n/);
    const values = lines.map((l) => /^merge_evidence:(.*)$/.exec(l)?.[1].trim()).filter((v) => v !== undefined);
    if (values.length) found.push(values.at(-1));
  }
  return found;
}

// Every level counts and the strictest value wins, so a project can tighten the user's choice and never loosen it.
// Without `cwd` the answer is the user's value alone.
export function mergeEvidence(env = process.env, cwd = '') {
  let found;
  let source = 'project';
  try {
    const project = cwd ? projectValues(cwd).map((value) => ({ value, source })) : [];
    source = 'user';
    const option = String(env.CLAUDE_PLUGIN_OPTION_MERGE_EVIDENCE ?? '').trim();
    const line = readOwnerOverrides(env).merge_evidence;
    found = [
      ...project,
      ...(option ? [{ value: option, source }] : []),
      ...(line === undefined ? [] : [{ value: line, source }]),
    ];
  } catch {
    return { value: STRICT, source, problem: 'unreadable' };
  }
  const unknown = found.find((f) => !VALUES.includes(f.value));
  if (unknown) return { value: STRICT, source: unknown.source, problem: 'unknown value' };
  const chosen = found.find((f) => f.value === STRICT) ?? found[0];
  return chosen ? { value: chosen.value, source: chosen.source } : { value: VALUES[0], source: 'default' };
}

/** The session-start line: the user's value only, since the pull request's repository is not known there. */
export function mergeEvidenceLine(env) {
  const { value, problem } = mergeEvidence(env);
  return `user merge_evidence: ${value}${problem ? ` (${problem}, so the stricter one)` : ''}`;
}
