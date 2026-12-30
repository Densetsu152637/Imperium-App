#!/usr/bin/env node
// SubagentStart, Doctrine plugin agents only (agent_type "doctrine:<profile>"; hooks.json matcher "^doctrine:").
// Injects the leaf entrance and Claude leaf controls from the plugin root or the workflowDir option as
// hookSpecificOutput.additionalContext, so a plugin-agent leaf starts with its entrance in context and needs no
// bootstrap reads. The header also names the session's report inbox (from session_id), the folder the leaf writes
// its result file to before handing back the pointer line. The agent's own body is its profile. Over MAX_CHARS the part becomes a short pointer to the file;
// text is never cut mid-rule. Other subagents (general-purpose and the like) get nothing. Fails open.
// It also records the agent's start time, which the result gate needs before it offers a corrected pointer line.
import fs from 'node:fs';
import { POINTER_FORM, resultShortForm } from './lib/result-block.mjs';
import { isMain, runHook, str } from './lib/hook-io.mjs';
import { FILE_NAME_RULE, inboxDir, recordAgentStart, slashed } from './lib/report-inbox.mjs';
import { PLUGIN_AGENT_TYPE } from './lib/result-block.mjs';
import { section } from '../check-docs/markdown.mjs';
import { workflowRoot } from './lib/workflow-loader.mjs';
import { checkoutLine } from './lib/start-checkout.mjs';

export const MAX_CHARS = 9500;
export const LEAF_FILE = 'workflows/AGENTS.leaf.md';
export const CLAUDE_ADAPTER = 'hosts/claude-code.md';

/** An older workflow checkout may have no adapter or no Leaf section. */
export function claudeLeafControls(root) {
  try {
    const adapter = fs.readFileSync(`${root}/${CLAUDE_ADAPTER}`, 'utf8').replace(/\r\n/g, '\n');
    return section(adapter, 'Leaf')?.lines.join('\n').trim() ?? '';
  } catch {
    return '';
  }
}

/** The inbox sentence for a session, or '' when the session id is unknown. */
export function inboxLine(sessionId, env = process.env) {
  if (!str(sessionId)) return '';
  return ` Your report inbox: ${slashed(inboxDir(sessionId, env))}/ (file <task-id>.r<N>.md; ${FILE_NAME_RULE}).`;
}

/** The block and line the result gate accepts, shown at the start so the leaf can copy them. */
export function resultForm() {
  return `Hand back only \`${POINTER_FORM}\` (plus \` | open: <goal>\` unless all pass); a forced output schema replaces both. End the file with:\n\`\`\`json\n${resultShortForm()}\n\`\`\``;
}

/** The entrance without what the start text does not need: title, role line, anchors, outer table pipes, blank
 *  lines and the URL of a link whose target is linked again further down. */
export function compactEntrance(text) {
  return text
    .replace(/^# .*\n+Role: .*\n+/, '')
    .replace(/<a id="[^"]*"><\/a>/g, '')
    .replace(/^\|[-| ]+\|\n/gm, '')
    .replace(/^\| (.*) \|$/gm, '$1')
    .replace(/\n{2,}/g, '\n')
    .replace(/\[([^\]]+)\]\(([^)]+)\)/g, (link, label, url, at, all) => (all.includes(`](${url})`, at + link.length) ? label : link));
}

function head(agentType, dir, inbox) {
  return `[Imperium Doctrine leaf entrance] You run as agent ${agentType}, a leaf. ${LEAF_FILE} follows (do not reread); links resolve from ${dir}/workflows/.${inbox}\n${resultForm()}`;
}

/** The start part for a plugin agent, or null when the input is not one or the entrance cannot be read. */
export function buildStartPart(agentType, env = process.env, sessionId = '') {
  const inbox = inboxLine(sessionId, env);
  const { dir } = workflowRoot(env);
  let text;
  try {
    text = fs.readFileSync(`${dir}/${LEAF_FILE}`, 'utf8').replace(/^﻿/, '').split(/\r?\n/).join('\n').trim();
  } catch {
    return `[Imperium Doctrine leaf entrance] You run as agent ${agentType}, a leaf. The leaf entrance ${dir}/${LEAF_FILE} could not be read by the start hook: read it before any other work.${inbox}`;
  }
  const full = `${head(agentType, dir, inbox)}\n\n${compactEntrance(text)}`;
  if (full.length <= MAX_CHARS) {
    const controls = claudeLeafControls(dir);
    if (!controls) return full;
    const route = `Claude leaf controls are in ${dir}/${CLAUDE_ADAPTER}#leaf.`;
    const combined = `${full}\n\nRelative links below resolve from ${dir}/hosts/.\n\n${controls}`;
    if (combined.length <= MAX_CHARS) return combined;
    const pointer = `${full}\n\n${route}`;
    return pointer.length <= MAX_CHARS ? pointer : full;
  }
  return `[Imperium Doctrine leaf entrance] You run as agent ${agentType}, a leaf. The entrance is too large to inject here: read ${dir}/${LEAF_FILE} before any other work.${inbox}\n${resultForm()}`;
}

/** SubagentStart input for a Doctrine agent type: returns additionalContext carrying the leaf entrance, or null for other agents and events. */
export function handle(input, env = process.env) {
  if (str(input.hook_event_name) !== 'SubagentStart') return null;
  const agentType = str(input.agent_type);
  if (!PLUGIN_AGENT_TYPE.test(agentType)) return null;
  recordAgentStart(input, env);
  const text = buildStartPart(agentType, env, str(input.session_id));
  if (!text) return null;
  const checkout = checkoutLine(str(input.cwd));
  const additionalContext = checkout && text.length + checkout.length < MAX_CHARS ? `${text}\n\n${checkout}` : text;
  return { hookSpecificOutput: { hookEventName: 'SubagentStart', additionalContext } };
}

if (isMain(import.meta.url)) await runHook('subagent-start', handle);
