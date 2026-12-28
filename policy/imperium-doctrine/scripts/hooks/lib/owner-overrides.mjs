import fs from 'node:fs';
import path from 'node:path';
import { workflowRoot } from './workflow-loader.mjs';

// Each key opts in independently. Last valid occurrence wins.
export function readOwnerOverrides(env = process.env) {
  let contents;
  try {
    contents = fs.readFileSync(path.join(workflowRoot(env).dir, 'local-paths', 'overrides.md'), 'utf8');
  } catch (error) {
    if (error.code === 'ENOENT') return {};
    throw error;
  }
  const overrides = {};
  for (const line of contents.split(/\r?\n/)) {
    const flag = /^(root_edits_code|builds_use_hardware_lock):[ \t]*(true|false)[ \t]*$/.exec(line.replace(/^\uFEFF/, ''));
    if (flag) overrides[flag[1]] = flag[2] === 'true';
    const cap = /^implementers_per_repo:[ \t]*([1-9]\d*)[ \t]*$/.exec(line.replace(/^\uFEFF/, ''));
    if (cap && Number.isSafeInteger(Number(cap[1]))) overrides.implementers_per_repo = Number(cap[1]);
    const evidence = /^merge_evidence:(.*)$/.exec(line.replace(/^\uFEFF/, ''));
    if (evidence) overrides.merge_evidence = evidence[1].trim();
  }
  return overrides;
}

export const ROOT_EDIT_REASON = 'DOCTRINE-DENY:owner-overrides: root_edits_code is false. Route code edits to the repository implementer or a local mechanical fixer.';

export const isDocumentation = (file) => /\.(?:md|markdown|rst|adoc)$/i.test(file);
