#!/usr/bin/env node
// SessionStart, main session only (silent when agent_id is present). Five parts, each its own hook output so
// each stays under the host's 10,000-character limit for injected context:
//   --part workflow      directive + the root workflow (workflows/AGENTS.root.md), from the plugin root or the
//                        workflowDir option; on compact/clear/resume it also deletes the session's intake marker
//   --part instructions  pointer-only, no CLAUDE.md text: startup: silent when the user's ~/.claude/CLAUDE.md reaches
//                        the workflow's CLAUDE.md, else a pointer to it and AGENTS.md; clear/compact/resume/fork:
//                        a short note that the user's CLAUDE.md and its imports are the rules again
//   --part persona       the selected personality, voice strength, a root-only note, the lesson-candidates path and
//                        the session's report inbox with its rollup command
//   --part ledger        the open owner requests of this session's queue first, then a short summary of the persistent work ledger (open items, next actions, items waiting on the user),
//                        so a new or compacted session recovers in-flight work (see lib/ledger-part.mjs); silent when empty
//   --part skills        one line per doctrine skill from its SKILL.md frontmatter, because the host may list a
//                        skill by name only (see lib/skills-index.mjs)
//   Hook order is persona, ledger, workflow, instructions, skills (the most critical part first). No --part = all five joined,
//   fitted to TOTAL_BUDGET.
// Fails open.
import fs from 'node:fs';
import path from 'node:path';
import {
  candidatesPath, dataDir, isMain, isSubagent, pluginRoot, runHook, str,
} from './lib/hook-io.mjs';
import { clearIntake } from './lib/intake-state.mjs';
import { inboxDir, slashed } from './lib/report-inbox.mjs';
import { buildLedgerPart } from './lib/ledger-part.mjs';
import { startText } from '../ledger/queue/intake.mjs';
import { mergeEvidenceLine } from './lib/merge-evidence.mjs';
import { currentPersonality } from './lib/personality-aliases.mjs';
import { buildSkillsPart } from './lib/skills-index.mjs';
import { buildInstructionsPart, buildWorkflowPart, SOURCES } from './lib/workflow-loader.mjs';

export const MAX_CHARS = 9500;
// Precautionary combined size for the five parts. The host caps each entry at 10,000 characters and has no
// confirmed total cap. (Entries missing on resume were the host skipping text identical to an entry already in the
// resumed transcript, not a size cap.)
// 20,100 (Unreleased, DCT-GUIDE2WF/1): the owner-index row and the two saved-workflow lines add about 260 characters
// to the measured combined total at the 120-character install path; the host has no confirmed total cap.
// 20,300 (0.15.0 train): the merged workflow wiring, swarm skill rows and index text measured 20,122 at the 120-character install path; still
// precautionary, the host has no confirmed total cap.
// 21,100 (0.17.1, DCT-RULE/voice, 2026-12-22): the restored persona files (Niccolò Machiavelli the longest) and the
// merged release/0.17.1 text measured 20,716 to 20,956 in CI and up to 21,020 locally at the 120-character install path;
// the total rises from 20,300 to 21,100, the next hundred above the largest measured total. Still precautionary,
// the host has no confirmed total cap.
// 21,700 (0.19.0, DCT-QUEUE/1, 2026-12-27): the request queue section adds 623 characters to the root workflow. Still
// precautionary, the host has no confirmed total cap.
export const TOTAL_BUDGET = 21700;
const NOT_PERSONALITY = new Set(['catalogue.md', 'voice.md']);
const PARTS = ['persona', 'ledger', 'workflow', 'instructions', 'skills'];

/** Returns { file, name } for a valid selection, { invalid: name } for a bad one, or null when nothing is selected. */
export function selectPersonality(env = process.env) {
  let raw = str(env.CLAUDE_PLUGIN_OPTION_PERSONALITY).trim();
  if (!raw) {
    try {
      const t = fs.readFileSync(path.join(dataDir(env), 'personality.txt'), 'utf8').replace(/^\uFEFF/, '');
      raw = (t.split(/\r?\n/).find((l) => l.trim()) ?? '').trim().replace(/^Personality:\s*/i, '');
    } catch {
      raw = '';
    }
  }
  if (!raw) return null;
  raw = currentPersonality(raw);
  if (!/^[a-z0-9_]+\.md$/.test(raw) || NOT_PERSONALITY.has(raw)) return { invalid: raw };
  const file = path.join(pluginRoot(env), 'personalities', raw);
  try {
    if (!fs.statSync(file).isFile()) return { invalid: raw };
  } catch {
    return { invalid: raw };
  }
  return { file, name: raw };
}

function readText(file) {
  try {
    return fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/).join('\n').trim();
  } catch {
    return '';
  }
}

/** Above this many untriaged lessons the candidates line asks for triage. */
const TRIAGE_DUE_OVER = 20;

/** How many lessons wait in the candidates file (triage deletes its lines); empty when it cannot be read. */
function waitingNote(env) {
  try {
    const count = fs.readFileSync(candidatesPath(env), 'utf8').split('\n').filter((l) => l.trim()).length;
    return count ? ` (${count} waiting${count > TRIAGE_DUE_OVER ? ', triage due' : ''})` : '';
  } catch {
    return '';
  }
}

function candidatesNote(env, sessionId = '') {
  const note = `${mergeEvidenceLine(env)}
lesson candidates file: ${candidatesPath(env)}${waitingNote(env)}`;
  if (!str(sessionId)) return note;
  const script = slashed(path.join(pluginRoot(env), 'scripts', 'inbox.mjs'));
  return `${note}
Report inbox (leaf result files) for this session: ${slashed(inboxDir(sessionId, env))}/; rollup: node ${script} --session ${sessionId}`;
}

/** The persona part: personality + voice + root-only note + candidates path (the note alone without a valid selection). */
export function buildContext(env = process.env, sessionId = '') {
  const note = candidatesNote(env, sessionId);
  const sel = selectPersonality(env);
  if (!sel?.file) {
    const invalid = sel?.invalid ? ` The configured personality "${sel.invalid}" is not a file in the plugin's personalities/ directory, so none is loaded.` : '';
    return `${note}${invalid}`;
  }
  const root = pluginRoot(env);
  const voice = readText(path.join(root, 'personalities', 'voice.md'));
  const head = `Root-only personality (selected: ${sel.name}). It governs your user-facing tone only; output styles set length and format, not voice. Never pass it to subagents, briefs or deliverables.`;
  const tail = `\n\n${note}`;
  let persona = readText(sel.file);
  const fixed = head.length + tail.length + voice.length + 40;
  if (fixed + persona.length > MAX_CHARS) {
    // Cut at the last line break that fits, so no rule is left half-written.
    const cut = persona.slice(0, Math.max(0, MAX_CHARS - fixed));
    persona = cut.slice(0, Math.max(0, cut.lastIndexOf('\n'))).trimEnd();
  }
  const parts = [head, persona];
  if (voice) parts.push(voice);
  return parts.join('\n\n') + tail;
}

function personaPointer(env, sessionId) {
  const sel = selectPersonality(env);
  const note = candidatesNote(env, sessionId);
  if (!sel?.file) return note;
  const root = pluginRoot(env).split('\\').join('/');
  return `Root-only personality (selected: ${sel.name}): read ${root}/personalities/${sel.name} and ${root}/personalities/voice.md and apply them to your user-facing replies only.\n\n${note}`;
}

/** The ledger part led by the owner queue's text, which is never shortened to a pointer. */
function withQueue(queue, ledger) {
  if (!queue) return ledger;
  const join = (text) => [queue, text].filter(Boolean).join('\n\n');
  return { full: join(ledger?.full), pointer: join(ledger?.pointer) };
}

/** Collect the wanted parts as { full, mid?, pointer }; absent parts are skipped. */
function collect(parts, source, env, input) {
  const sessionId = str(input.session_id);
  const out = {};
  let unreadable = false;
  if (parts.includes('persona')) out.persona = { full: buildContext(env, sessionId), pointer: personaPointer(env, sessionId) };
  if (parts.includes('ledger')) out.ledger = withQueue(startText(input, env), buildLedgerPart(env));
  if (parts.includes('workflow')) {
    out.workflow = buildWorkflowPart(source, env);
    unreadable = !!out.workflow?.unreadable;
  }
  if (parts.includes('instructions') && !unreadable) out.instructions = buildInstructionsPart(source, env);
  if (parts.includes('skills')) out.skills = buildSkillsPart(env);
  return out;
}

/**
 * Join the entries under the cap. Over the cap, entries shrink from the last to the first: full text, then the
 * unexpanded form (when there is one), then a short pointer. Text is never cut mid-rule.
 */
export function fit(entries, max = MAX_CHARS) {
  const list = Object.values(entries).filter(Boolean).map((e) => ({ ...e, text: e.full }));
  const total = () => list.map((e) => e.text).join('\n\n').length;
  for (const level of ['mid', 'pointer']) {
    for (let i = list.length - 1; i >= 0 && total() > max; i--) {
      const e = list[i];
      if (level === 'mid' && e.mid && e.text === e.full) e.text = e.mid;
      else if (level === 'pointer' && e.text !== e.pointer) e.text = e.pointer;
    }
  }
  return list.map((e) => e.text).filter(Boolean).join('\n\n');
}

/** SessionStart input from root: returns additionalContext (workflow, skills and instructions parts, fitted to the budget) or null. opts.part restricts the output to one part. */
export function handle(input, env = process.env, opts = {}) {
  if (isSubagent(input)) return null;
  const ev = str(input.hook_event_name);
  if (ev && ev !== 'SessionStart') return null;
  const parts = PARTS.includes(opts.part) ? [opts.part] : PARTS;
  const source = SOURCES.includes(str(input.source)) ? str(input.source) : 'startup';
  // Intake must be redone after the context is cleared, compacted or resumed; done once, in the workflow part.
  if (parts.includes('workflow') && ['compact', 'clear', 'resume'].includes(source)) clearIntake(input.session_id, env);
  const text = fit(collect(parts, source, env, input), parts.length > 1 ? TOTAL_BUDGET : MAX_CHARS);
  if (!text) return null;
  return { hookSpecificOutput: { hookEventName: 'SessionStart', additionalContext: text } };
}

function partArg(argv = process.argv) {
  const i = argv.indexOf('--part');
  return i >= 0 ? argv[i + 1] : undefined;
}

if (isMain(import.meta.url)) await runHook('session-start', (input, env) => handle(input, env, { part: partArg() }));
