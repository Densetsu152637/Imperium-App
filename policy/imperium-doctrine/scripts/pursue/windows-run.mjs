// The launcher receives command and cancellation on inherited stdin. Its
// inherited descriptor 3 is a private status channel, separate from shell I/O.
import { spawn } from 'node:child_process';
import path from 'node:path';
import { captureOutput, releaseCommand } from './command-output.mjs';
import { err, ok } from './result.mjs';
import { WINDOWS_JOB_COMMAND } from './windows-job-command.mjs';

// A busy PC can need many seconds to start PowerShell; the command's own deadline starts only afterwards.
const SETUP_MS = 15000;
const CLEANUP_MS = 1000;
const EXIT_GRACE_MS = 250;
const STATUS_BYTES = 256;
const CMD_LINE_LIMIT = 8191;
const WINDOWS_LINE_LIMIT = 32766; // Leave one code unit for the CreateProcessW terminator.

function quoteWindowsArgument(text) {
  if (text.length && !/[\s"]/.test(text)) return text;
  const escaped = text.replace(/(\\*)"/g, '$1$1\\"').replace(/\\+$/, '$&$&');
  return '"' + escaped + '"';
}

function commandPayload(cmd, env) {
  try {
    const shell = env.ComSpec || path.join(env.SystemRoot, 'System32', 'cmd.exe');
    const isCmd = /^(?:.*\\)?cmd(?:\.exe)?$/i.test(shell);
    const limit = isCmd ? CMD_LINE_LIMIT : WINDOWS_LINE_LIMIT;
    const limitError = 'Windows command line exceeds ' + limit + ' UTF-16 code units including the shell wrapper';
    if (shell.length + cmd.length > limit) return err(limitError);
    if (cmd.includes('\0')) return err('check command contains a null character');

    // Match Node's shell:true: cmd.exe receives a verbatim argument after /s /c.
    const command = isCmd ? quoteWindowsArgument(shell) + ' /d /s /c "' + cmd + '"'
      : quoteWindowsArgument(shell) + ' -c ' + quoteWindowsArgument(cmd);
    if (command.length > limit) return err(limitError);

    const names = Object.keys(env).sort((a, b) => {
      const left = a.toUpperCase();
      const right = b.toUpperCase();
      return left === right ? 0 : left < right ? -1 : 1;
    });
    const environment = names.map((name) => name + '=' + env[name]).join('\0') + '\0\0';
    return ok(Buffer.from(command, 'utf16le').toString('base64') + '\n'
      + Buffer.from(environment, 'utf16le').toString('base64') + '\n');
  } catch {
    return err('could not prepare Windows check command and environment');
  }
}

function prepareLauncher(cwd) {
  const systemRoot = process.env.SystemRoot;
  if (!systemRoot || !path.win32.isAbsolute(systemRoot)) return { startError: 'cannot locate Windows PowerShell' };
  const executable = path.join(systemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  try {
    const child = spawn(executable, ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', WINDOWS_JOB_COMMAND], {
      cwd, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe', 'pipe'],
    });
    return { child };
  } catch (error) {
    return { startError: error.code ?? 'cannot start Windows PowerShell' };
  }
}

function observeStatus(stream, receive, fail) {
  let tail = '';
  let length = 0;
  stream.on('data', (chunk) => {
    length += chunk.length;
    if (length > STATUS_BYTES || chunk.some((byte) => byte > 127)) {
      fail('invalid Windows job status size or encoding');
      stream.destroy();
      return;
    }
    const lines = (tail + chunk.toString('ascii')).split('\n');
    tail = lines.pop();
    for (const line of lines) receive(line.replace(/\r$/, ''));
  });
  stream.on('end', () => { if (tail) fail('incomplete Windows job status frame'); });
  stream.on('error', () => fail('cannot read Windows job status channel'));
}

function parseTerminal(message, started, stopping) {
  const exit = /^exit (\d{1,10})$/.exec(message);
  if (exit && started && Number(exit[1]) <= 0xffffffff) return { exit: Number(exit[1]) | 0 };
  if (message === 'stopped' && started && stopping) return {};
  if (/^error [\x20-\x7e]+$/.test(message)) return { startError: message.slice(6) };
  if (started && /^unknown [\x20-\x7e]+$/.test(message)) return { cleanupError: message.slice(8) };
  return null;
}

function runLauncher(child, command, timeoutMs) {
  return new Promise((resolve) => {
    const output = captureOutput(child);
    const status = child.stdio[3];
    const state = {
      started: false, timedOut: false, exited: false, settled: false, terminal: null, failure: null, protocolError: null,
      deadline: null, forceStop: null, cleanupDeadline: null,
    };

    function finish(result = {}) {
      if (state.settled) return;
      state.settled = true;
      clearTimeout(state.deadline);
      clearTimeout(state.forceStop);
      clearTimeout(state.cleanupDeadline);
      child.stdin.destroy();
      status.destroy();
      releaseCommand(child);
      resolve({
        ...output(), exit: result.exit ?? null, startError: state.failure ?? result.startError ?? null,
        timedOut: state.timedOut, cleanupError: result.cleanupError ?? null,
      });
    }

    function awaitRetirement(cancel) {
      if (state.cleanupDeadline) return;
      clearTimeout(state.deadline);
      if (cancel && state.started) child.stdin.end('stop\n');
      else child.stdin.end();
      state.forceStop = setTimeout(() => { if (!state.exited) child.kill(); }, CLEANUP_MS - EXIT_GRACE_MS);
      state.cleanupDeadline = setTimeout(() => {
        if (state.exited && state.terminal && !state.protocolError) finish(state.terminal);
        else if (!state.exited) finish({ cleanupError: 'Windows job supervisor exit was not observed' });
        else if (state.started) finish({ cleanupError: state.protocolError ?? 'Windows job termination was not confirmed' });
        else finish();
      }, CLEANUP_MS);
    }

    function protocolFailure(reason) {
      state.protocolError ??= reason;
      state.failure ??= reason;
      awaitRetirement(true);
    }

    function receive(message) {
      if (state.protocolError) return;
      if (message === 'ready' && !state.started && !state.cleanupDeadline && !state.terminal) {
        state.started = true;
        clearTimeout(state.deadline);
        state.deadline = setTimeout(() => {
          state.timedOut = true;
          awaitRetirement(true);
        }, timeoutMs);
        child.stdin.write(command);
        return;
      }
      if (message === 'ready' && !state.started && state.cleanupDeadline && !state.terminal) return;
      const result = parseTerminal(message, state.started, state.timedOut);
      if (!result || state.terminal) {
        protocolFailure('invalid Windows job status frame');
        return;
      }
      state.terminal = result;
      awaitRetirement(false);
    }

    child.stdin.on('error', () => {}); // Status and process exit settle failed writes.
    child.on('error', (error) => { state.failure ??= error.code ?? 'cannot operate Windows job supervisor'; });
    child.once('exit', () => { state.exited = true; });
    child.once('close', (code, signal) => {
      if (state.protocolError) {
        finish(state.started ? { cleanupError: state.protocolError } : {});
      } else if (state.terminal) {
        finish(state.terminal);
      } else if (state.started) {
        finish({ cleanupError: 'Windows job termination was not confirmed' });
      } else {
        finish({ startError: 'Windows PowerShell could not initialize the job launcher (exit ' + (code ?? signal ?? 'unknown') + ')' });
      }
    });
    observeStatus(status, receive, protocolFailure);
    state.deadline = setTimeout(() => {
      state.failure = 'Windows job supervisor setup timed out';
      awaitRetirement(true);
    }, SETUP_MS);
  });
}

/** Run one Windows check inside a private Job Object and return its observed outcome. */
export function runWindowsCommand(cmd, { timeoutMs, cwd }, launch = prepareLauncher) {
  const prepared = commandPayload(cmd, process.env);
  const launcher = prepared.ok ? launch(cwd) : { startError: prepared.error };
  if (!launcher.child) {
    return Promise.resolve({ stdout: '', stderr: '', exit: null, startError: launcher.startError,
      timedOut: false, cleanupError: null });
  }
  return runLauncher(launcher.child, prepared.value, timeoutMs);
}
