#!/usr/bin/env node
// The Claude plan check, run for subagents by git-guard (Bash, PowerShell, Monitor) and intake-gate (file writers),
// so it starts no process of its own. It keeps a subagent on the agent's side of a live plan (plan tool 0.2.0 and
// later): the plan tool with the coordinating session's statements (`--as root`, `--branch-copy`) and edits inside a
// registered graph directory are refused. Root is never checked, and nothing is checked until the tool's registry of
// live plans (live.json in its state folder) lists a plan. It stops mistakes, not intent: a script file, a program or
// statement held in a variable (other than `node "$PLAN"`), and text piped into a shell all pass.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { isSubagent, preToolDecision, str } from './lib/hook-io.mjs';
import { parseCommands } from './lib/shell-parse.mjs';

/** Longest command read, as in the Git guard. */
const MAX_COMMAND_CHARS = 1000000;
const MAX_DEPTH = 3;
/** These run some of their arguments, or their standard input, as a command line. */
const RUNNERS = new Set(['bash', 'sh', 'zsh', 'dash', 'pwsh', 'powershell', 'cmd', 'eval', 'iex', 'invoke-expression',
  'start-process']);
/** These only start the program named after them. */
const WRAPPERS = new Set(['env', 'sudo', 'xargs', 'nohup', 'timeout', 'nice', 'time', 'command', 'exec', 'call', '&',
  'npx', 'bun', 'bunx', 'pnpm', 'deno', 'tsx', 'wsl', 'find']);
/** Shell words that stand before the command they run. */
const KEYWORDS = new Set(['do', 'then', 'else', 'elif', 'if', 'while', 'until', '!', '{', 'coproc']);
const COMMAND_TOOLS = new Set(['Bash', 'PowerShell', 'Monitor']);
const EDIT_TOOLS = new Set(['Edit', 'Write', 'NotebookEdit']);
/** MCP file writers, matched as in hooks.json. */
const MCP_WRITER = /^mcp__.*(?:filesystem|desktop-commander)__(?:write_file|edit_file|edit_block|move_file|write_pdf)$/;
/** Where a writer names what it writes (a move also changes its source). */
const PATH_FIELDS = ['file_path', 'notebook_path', 'path', 'source', 'destination', 'outputPath'];
/** Every live plan folder keeps its history here. */
const HISTORY = '.plan.history.jsonl';

const stateDir = (env) => env.IMPERIUM_PLAN_STATE_DIR || path.join(os.homedir(), '.imperium-tools', 'plan-state');

/** The registered graph directories, excluding unrelated files in their checkouts. */
export function liveFolders(env) {
  let text;
  try {
    text = fs.readFileSync(path.join(stateDir(env), 'live.json'), 'utf8');
  } catch (e) {
    return e.code === 'ENOENT' || e.code === 'ENOTDIR' ? [] : null;
  }
  try {
    const plans = Object.values(JSON.parse(text).plans);
    const valid = plans.every((entry) => [entry.worktree, entry.plan].every((folder) => typeof folder === 'string' && folder));
    return valid ? plans.map((entry) => entry.plan) : null;
  } catch {
    return null;
  }
}

const programName = (word) => word.split(/[\\/]/).pop().toLowerCase().replace(/\.(exe|cmd)$/, '');

const statesRoot = (words) => words.some((word, i) =>
  word === '--branch-copy' || word === '--as=root' || (word === '--as' && words[i + 1] === 'root'));

const isNode = (name) => name === 'node' || name === 'nodejs';
const isPlanTool = (word) => programName(word) === 'plan.mjs';

/** The index of the command's first word: past assignments, shell keywords and `function name`. */
function lead(words) {
  let at = 0;
  while (at < words.length) {
    if (KEYWORDS.has(words[at]) || /^\w+=/.test(words[at])) at += 1;
    else if (words[at] === 'function') at += 2;
    // PowerShell: `$r = node ...`.
    else if (/^\$[\w:]+$/.test(words[at]) && words[at + 1] === '=') at += 2;
    else break;
  }
  return at;
}

/** The words from the program the command starts, past wrappers too, to Node, the plan tool or a shell. */
function started(words) {
  const rest = words.slice(lead(words));
  if (!rest.length) return [];
  rest[0] = rest[0].replace(/^\$[\w:]+=/, '');
  if (!WRAPPERS.has(programName(rest[0]))) return rest;
  const at = rest.findIndex((word, i) => i > 0
    && (isNode(programName(word)) || isPlanTool(word) || RUNNERS.has(programName(word))));
  return at < 0 ? [] : rest.slice(at);
}

/** True when these words run the plan tool with a coordinating session's statement. */
function runsAsRoot(words) {
  if (!words.length || !(isNode(programName(words[0])) || isPlanTool(words[0]))) return false;
  // `node "$PLAN"` in a command that names a plan is taken to be the tool.
  const at = words.findIndex((word) => isPlanTool(word) || /^[$%]/.test(word));
  return at >= 0 && statesRoot(words.slice(at + 1));
}

/** True when a command line, or one it hands to a shell, does. A command that only mentions the words does not. */
function passesRootStatement(command, shell, depth = 0) {
  return parseCommands(command, { shell }).some(({ words, stdin }) => {
    const program = started(words);
    if (runsAsRoot(program)) return true;
    const runner = program.length ? programName(program[0]) : '';
    if (!RUNNERS.has(runner) || depth >= MAX_DEPTH) return false;
    // `cmd /c node ...` and `eval node ...` pass the command unquoted.
    const tail = program.findIndex((word, i) => i > 0 && (isNode(programName(word)) || isPlanTool(word)));
    if (tail > 0 && runsAsRoot(program.slice(tail))) return true;
    const inner = runner === 'pwsh' || runner === 'powershell' ? 'powershell' : 'bash';
    return [...program.slice(1).filter((word) => /\s/.test(word)), ...(stdin ?? []).map((body) => body.text)]
      .some((text) => passesRootStatement(text, inner, depth + 1));
  });
}

/** Git Bash spells a drive `/c/...`. */
const native = (file) => (process.platform === 'win32' ? file.replace(/^\/([a-z])(?=\/|$)/i, '$1:') : file);

/** The real path of the nearest part that exists, with the rest appended, so links and short names compare alike. */
function realish(target) {
  try {
    return fs.realpathSync.native(target);
  } catch {
    const parent = path.dirname(target);
    return parent === target ? target : path.join(realish(parent), path.basename(target));
  }
}

const isInside = (folder, target) => {
  const relative = path.relative(realish(path.resolve(native(folder))), target);
  return relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
};

const deny = (rule, message) => preToolDecision('deny', `DOCTRINE-DENY:${rule}: ${message}`);
const UNREADABLE = 'this call cannot be read, and a live plan exists. Send a plain command or file path.';

function checkCommand(input, tool) {
  const command = input.tool_input?.command;
  // Monitor can watch a web socket instead of running a command.
  if (tool === 'Monitor' && command === undefined) return null;
  if (typeof command !== 'string' || command.length > MAX_COMMAND_CHARS) return deny('plan-unreadable', UNREADABLE);
  // The statements are the plan tool's; another program's `--as root` is not this guard's business.
  if (!/plan/i.test(command) || !passesRootStatement(command, tool === 'PowerShell' ? 'powershell' : 'bash')) return null;
  return deny('plan-root', '`--as root` and `--branch-copy` are the coordinating session\'s. Name no plan or node, use `claim renew`, `update` and `claim end --pr`, and report what root has to do.');
}

/** True when a folder above the file keeps a plan history: what still marks a live folder without the registry. */
function besideHistory(target) {
  const folder = path.dirname(target);
  return folder !== target && (fs.existsSync(path.join(folder, HISTORY)) || besideHistory(folder));
}

function checkEdit(input, folders) {
  const files = PATH_FIELDS.map((field) => input.tool_input?.[field]).filter((file) => typeof file === 'string' && file);
  if (!files.length) return deny('plan-unreadable', UNREADABLE);
  const moving = input.tool_name.endsWith('__move_file');
  const inside = files.some((file) => {
    const target = realish(path.resolve(native(str(input.cwd) || process.cwd()), native(file)));
    return folders ? folders.some((folder) => isInside(folder, target)
      || (moving && isInside(target, realish(path.resolve(native(folder)))))) : besideHistory(target);
  });
  return inside
    ? deny('plan-files', 'this file is in a live plan, which only the plan tool writes. Report with `update` in the claimed worktree.')
    : null;
}

/** A denial for a subagent, or null to leave the call to the host. */
export function handle(input, env = process.env) {
  if (input.hook_event_name && input.hook_event_name !== 'PreToolUse') return null;
  const tool = str(input.tool_name);
  const writer = EDIT_TOOLS.has(tool) || MCP_WRITER.test(tool);
  if (!isSubagent(input) || !(writer || COMMAND_TOOLS.has(tool))) return null;
  const folders = liveFolders(env);
  if (folders && !folders.length) return null;
  try {
    return writer ? checkEdit(input, folders) : checkCommand(input, tool);
  } catch {
    return deny('plan-unreadable', UNREADABLE);
  }
}
