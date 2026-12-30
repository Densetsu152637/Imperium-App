#!/usr/bin/env node
import { capture } from '../context/core.mjs';
import { indexGate } from './lib/index-gate.mjs';
import { adoptContext } from './lib/context-adopt.mjs';
import { isMain, runHook } from './lib/hook-io.mjs';

const EVENT = 'PostToolUse';
const SHELL_TOOLS = new Set(['Bash', 'PowerShell']);
const MCP_TOOLS = new Set([
  'mcp__filesystem__read_file',
  'mcp__filesystem__read_text_file',
  'mcp__filesystem__list_directory',
  'mcp__filesystem__search_files',
]);
const MCP_RESPONSE_FIELDS = new Set(['content', 'isError', 'structuredContent']);
const READ_ONLY_COMMANDS = [
  /^git +(?:log|show|diff)(?: +(?:--(?:oneline|stat|name-only|name-status|shortstat|summary|no-patch|no-ext-diff|no-textconv)|-\d+|--|[\w.:/*?\\][\w.:/*?\\-]*))*$/i,
  /^rg +(?:(?:-[niFSw]+|--files|--) +)*(?:[\w.:/*?\\][\w.:/*?\\-]*(?: +[\w.:/*?\\][\w.:/*?\\-]*)*|--files)$/i,
  /^gh +(?:issue|pr) +list(?: +--limit +\d+)?$/i,
  /^Get-Content(?: +-(?:LiteralPath|Path|Raw|TotalCount|Tail)| +[\w.:/*?\\][\w.:/*?\\-]*)+$/i,
];
const COMMAND_ERROR_PREFIX = /(?:^|\r?\n)[ \t]*(?:\x1b\[[\d;]*m)*(?:(?:fatal|error|rg|gh|bash|sh|zsh|pwsh|powershell|Get-Content|CategoryInfo|FullyQualifiedErrorId)[ \t]*:|Process exited with code -?[1-9]\d*\b)/i;
const COMMAND_ERROR_MESSAGE = /(?:^|[:\r\n])[ \t]*(?:Permission denied|Access is denied|No such file or directory|command not found|operation not permitted)\b/i;
const UNKNOWN_EXIT = 'Exit status unavailable from hook. Verify separately. Host may have truncated this output.';
const SHELL_RESPONSE_FIELDS = new Set([
  'output', 'stdout', 'stderr', 'exit_code', 'exitCode', 'interrupted', 'isImage',
  'session_id', 'sessionId', 'process_id', 'chunk_id', 'wall_time_seconds', 'original_token_count',
]);

function isRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function isTextBlock(block) {
  return isRecord(block) && block.type === 'text' && typeof block.text === 'string'
    && Object.keys(block).length === 2;
}

function mcpText(response, host) {
  // A failed Claude managed hook may receive a bare error string.
  if (host === 'codex' && !isRecord(response)) return null;
  if (isRecord(response) && (
    (response.isError !== undefined && response.isError !== false)
    || !Object.keys(response).every((key) => MCP_RESPONSE_FIELDS.has(key))
  )) return null;

  const blocks = isRecord(response) ? response.content : response;
  if (!Array.isArray(blocks) || !blocks.length || !blocks.every(isTextBlock)) return null;
  if (isRecord(response) && Object.hasOwn(response, 'structuredContent')) {
    const structured = response.structuredContent;
    if (blocks.length !== 1 || !isRecord(structured) || Object.keys(structured).length !== 1
      || structured.content !== blocks[0].text) return null;
  }
  return blocks.map(({ text }) => text).join('\n\n');
}

function shellMetadata(response, exitCode) {
  const lines = [`Process exited with code ${exitCode}.`];
  if (typeof response.chunk_id === 'string' && /^[A-Za-z0-9_-]{1,80}$/.test(response.chunk_id)) {
    lines.push(`Chunk ID: ${response.chunk_id}`);
  }
  if (Number.isFinite(response.wall_time_seconds) && response.wall_time_seconds >= 0) {
    lines.push(`Wall time: ${response.wall_time_seconds} seconds`);
  }
  if (Number.isSafeInteger(response.original_token_count) && response.original_token_count >= 0) {
    lines.push(`Original token count: ${response.original_token_count}`);
  }
  return lines.join('\n');
}

function shellEvidence(response, input) {
  if (typeof response === 'string') {
    // Native Codex hooks see finished output without the model-facing status header.
    // Limit this case to simple read-only commands whose visible output is the goal.
    const command = input.tool_input?.command;
    if (typeof command !== 'string' || /[^\x20-\x7e]/.test(command)) return null;
    if (!READ_ONLY_COMMANDS.some((pattern) => pattern.test(command.trim()))) return null;
    if (COMMAND_ERROR_PREFIX.test(response) || COMMAND_ERROR_MESSAGE.test(response)) return null;
    return { text: response, metadata: UNKNOWN_EXIT };
  }
  if (!isRecord(response) || !Object.keys(response).every((key) => SHELL_RESPONSE_FIELDS.has(key))) return null;
  if (response.session_id != null || response.sessionId != null || response.process_id != null) return null;
  if ((response.interrupted ?? false) !== false || (response.isImage ?? false) !== false) return null;

  const { exit_code: snakeExit, exitCode: camelExit, output, stdout, stderr } = response;
  const exitCode = snakeExit ?? camelExit;
  if (!Number.isSafeInteger(exitCode) || (snakeExit != null && camelExit != null && snakeExit !== camelExit)) return null;
  if ([output, stdout, stderr].some((stream) => stream !== undefined && typeof stream !== 'string')) return null;
  if (output !== undefined && (stdout !== undefined || stderr !== undefined)) return null;

  const text = output ?? (stderr ? `${stdout ?? ''}\n--- stderr ---\n${stderr}` : stdout);
  return text ? { text, metadata: shellMetadata(response, exitCode) } : null;
}

/**
 * Index eligible PostToolUse evidence and return host-specific feedback.
 * A permissions warning accompanies the original result. Null omits hook feedback.
 */
export function handleContext(input, env = process.env, host = 'codex') {
  if (input?.hook_event_name !== EVENT || !['codex', 'claude'].includes(host)) return null;

  const { tool_name: tool, tool_response: response } = input;
  const shell = host === 'codex' && SHELL_TOOLS.has(tool);
  if (!shell && !MCP_TOOLS.has(tool)) return null;
  const evidence = shell ? shellEvidence(response, input) : null;
  const text = shell ? evidence?.text : mcpText(response, host);
  if (!text) return null;

  const gate = indexGate(input, text, env, host);
  if (!gate.open) return gate.warning ? { systemMessage: gate.warning } : null;
  adoptContext(input, env, host);
  let refusal;
  const result = capture(input, text, env, host, {
    reportPermissionFailure: (warning) => { refusal = warning; },
  });
  if (result) gate.succeeded();
  const systemMessage = refusal && gate.failed(refusal);
  if (!result) return systemMessage ? { systemMessage } : null;
  if (host === 'codex') {
    const stopReason = evidence ? `${evidence.metadata}\n\n${result.preview}` : result.preview;
    return { continue: false, stopReason };
  }

  return {
    hookSpecificOutput: {
      hookEventName: EVENT,
      updatedToolOutput: [{ type: 'text', text: result.preview }],
    },
  };
}

/** Read one hook input from stdin and emit a durable preview or a permissions warning. */
export async function runContextHook(host = 'codex') {
  await runHook('context-output', (input, env) => handleContext(input, env, host), process.env, host);
}

if (isMain(import.meta.url)) {
  const args = process.argv.slice(2);
  if (args.length === 0) await runContextHook();
  if (args.length === 2 && args[0] === '--host') await runContextHook(args[1]);
}
