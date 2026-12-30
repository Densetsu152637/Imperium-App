#!/usr/bin/env node
import { randomUUID } from 'node:crypto';
import { resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { isMain } from '../lib/helpers.mjs';
import { capture, DEFAULT_CAPTURE_BYTES, shouldCapture, trimThreshold } from './core.mjs';

const MAX_INPUT_BYTES = 4 * 1024 * 1024;
const USAGE = 'Usage: node context/reduce.mjs --host codex|claude --session ID [--agent ID] [--cwd DIRECTORY]';

function parseOptions(argv) {
  try {
    const { values, tokens } = parseArgs({
      args: argv,
      options: {
        host: { type: 'string' },
        session: { type: 'string' },
        agent: { type: 'string' },
        cwd: { type: 'string' },
      },
      tokens: true,
    });
    const repeated = new Set(tokens.map((token) => token.name)).size !== tokens.length;
    if (repeated || !['codex', 'claude'].includes(values.host) || !values.session?.trim()) {
      return null;
    }
    if (Object.values(values).some((value) => !value.trim())) return null;
    return values;
  } catch {
    return null;
  }
}

async function readText(stdin) {
  if (stdin.isTTY) return { error: 'Pipe UTF-8 text into stdin.' };
  const chunks = [];
  let bytes = 0;
  try {
    for await (const chunk of stdin) {
      bytes += chunk.length;
      if (bytes > MAX_INPUT_BYTES) return { error: 'Input exceeds the 4 MiB limit.' };
      chunks.push(chunk);
    }
  } catch {
    return { error: 'Could not read stdin.' };
  }

  try {
    const text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })
      .decode(Buffer.concat(chunks, bytes));
    const containsControl = /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F-\u009F]/u.test(text);
    if (containsControl) return { error: 'Input contains unsupported control characters.' };
    return { text };
  } catch {
    return { error: 'Input is not valid UTF-8 text.' };
  }
}

function notIndexed(reason) {
  process.stderr.write(`Context reducer: not indexed. ${reason}\n`);
}

/** Read redirected stdin and return a process exit code after emitting text, a preview, or a diagnostic. */
async function main(argv, env) {
  const options = parseOptions(argv);
  if (!options) {
    process.stderr.write(`${USAGE}\n`);
    return 2;
  }

  const result = await readText(process.stdin);
  if (result.error) {
    notIndexed(result.error);
    return 1;
  }

  // Zero disables indexing. Retain the default small-input limit in that case.
  const trimDisabled = trimThreshold(env) === 0;
  const exceedsLimit = trimDisabled
    ? Buffer.byteLength(result.text) > DEFAULT_CAPTURE_BYTES
    : shouldCapture(result.text, env);
  if (!exceedsLimit) {
    process.stdout.write(result.text);
    notIndexed('Input is within the passthrough limit.');
    return 0;
  }
  if (trimDisabled) {
    notIndexed('The trim setting disables indexing.');
    return 1;
  }

  const input = {
    session_id: options.session,
    agent_id: options.agent,
    cwd: resolve(options.cwd ?? process.cwd()),
    tool_use_id: randomUUID(),
    tool_name: 'stdin',
  };
  const saved = capture(input, result.text, env, options.host);
  if (!saved) {
    notIndexed('Capture was skipped or storage was unavailable.');
    return 1;
  }
  process.stdout.write(`${saved.preview}\n`);
  return 0;
}

if (isMain(import.meta.url)) process.exitCode = await main(process.argv.slice(2), process.env);
