#!/usr/bin/env node
// PreToolUse(Skill), subagents only (non-empty agent_id; root has none and is never affected).
// DG6: a doctrine skill whose SKILL.md role-gate line (the first "Role:" line after the frontmatter) says
// "Role: root" is root-only, whole, for every non-root role, the critic included. The guard denies it with
// DOCTRINE-DENY:root-only-skill:. The skill name comes from tool_input.skill (confirmed from live transcripts);
// tool_input.command and tool_input.name are accepted as fallbacks. "doctrine:<name>" and a bare "<name>" both
// match; another plugin's "<plugin>:<name>" never does.
// Fails open: on unparseable input, an unknown skill or an unreadable skills index it allows the call and logs the
// reason to ${CLAUDE_PLUGIN_DATA}/hook-errors.jsonl. It never fails closed.
import fs from 'node:fs';
import path from 'node:path';
import {
  appendCounted, dataDir, isMain, isSubagent, pluginRoot, preToolDecision, runHook, str,
} from './lib/hook-io.mjs';
import { frontmatter } from './lib/skills-index.mjs';

const PREFIX = 'doctrine:';
const NAME = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

/** Append one fail-open record. Never throws. */
export function logFailOpen(input, reason, env = process.env) {
  try {
    appendCounted(path.join(dataDir(env), 'hook-errors.jsonl'), {
      ts: new Date().toISOString(),
      hook: 'skill-guard',
      session_id: str(input?.session_id),
      agent_id: str(input?.agent_id),
      reason,
    });
  } catch {
    /* logging must never affect behavior */
  }
}

/** The requested skill name, or '' when none can be read. */
export function requestedSkill(toolInput) {
  if (!toolInput || typeof toolInput !== 'object') return '';
  for (const k of ['skill', 'command', 'name']) {
    const v = str(toolInput[k]).trim().replace(/^\//, '');
    if (v) return v.split(/\s+/)[0];
  }
  return '';
}

/** The doctrine skill name a request names, or null for another plugin's skill or an invalid name. */
export function doctrineName(requested) {
  let n = requested;
  if (n.startsWith(PREFIX)) n = n.slice(PREFIX.length);
  else if (n.includes(':')) return null;
  return NAME.test(n) ? n : null;
}

/** The role-gate value ("root", "shared", ...) of a SKILL.md text: the first body line starting "Role:". */
export function roleOf(text) {
  const lines = String(text).replace(/^﻿/, '').split(/\r?\n/);
  let i = 0;
  if (lines[0]?.trim() === '---') {
    i = lines.findIndex((l, j) => j > 0 && l.trim() === '---');
    if (i < 0) return null;
    i += 1;
  }
  for (; i < lines.length; i++) {
    const m = /^Role:\s*([A-Za-z-]+)/.exec(lines[i]);
    if (m) return m[1].toLowerCase();
  }
  return null;
}

/**
 * The plugin's skills index: Map name -> role, keyed by frontmatter name and by directory name.
 * Throws when the skills directory cannot be read.
 */
export function skillRoles(env = process.env) {
  const dir = path.join(pluginRoot(env), 'skills');
  const roles = new Map();
  for (const d of fs.readdirSync(dir, { withFileTypes: true })) {
    if (!d.isDirectory()) continue;
    let text;
    try {
      text = fs.readFileSync(path.join(dir, d.name, 'SKILL.md'), 'utf8');
    } catch {
      continue;
    }
    const role = roleOf(text);
    if (!role) continue;
    roles.set(d.name, role);
    const fm = frontmatter(text);
    if (fm?.name) roles.set(fm.name, role);
  }
  return roles;
}

/** PreToolUse (Skill) input from a subagent: returns a deny decision object when the requested Doctrine skill is root only, else null; fails open on an unreadable index. */
export function handle(input, env = process.env) {
  if (str(input.hook_event_name) !== 'PreToolUse' || str(input.tool_name) !== 'Skill') return null;
  if (!isSubagent(input)) return null;
  const requested = requestedSkill(input.tool_input);
  if (!requested) {
    logFailOpen(input, 'no skill name in tool_input', env);
    return null;
  }
  const name = doctrineName(requested);
  if (!name) return null;
  let roles;
  try {
    roles = skillRoles(env);
  } catch (e) {
    logFailOpen(input, `skills index unreadable: ${String(e?.message ?? e)}`, env);
    return null;
  }
  if (roles.size === 0) {
    logFailOpen(input, 'skills index empty', env);
    return null;
  }
  if (roles.get(name) !== 'root') return null;
  return preToolDecision(
    'deny',
    `DOCTRINE-DENY:root-only-skill: doctrine:${name} is root only (its SKILL.md says "Role: root"); leaves and critics never load it. Use the leaf index instead (stalls and limits: skills/recovery/stalls.md; critic rounds: skills/review-gates/critic-rounds.md) or report the need to root.`,
  );
}

if (isMain(import.meta.url)) await runHook('skill-guard', handle);
