import { spawn } from 'node:child_process';
import { captureOutput, releaseCommand } from './command-output.mjs';
import { runWindowsCommand } from './windows-run.mjs';

const CLEANUP_MS = 1000;
const GROUP_POLL_MS = 20;

function exited(child) {
  return child.exitCode !== null || child.signalCode !== null;
}

function groupGone(pid) {
  try {
    process.kill(-pid, 0);
    return false;
  } catch (error) {
    return error.code === 'ESRCH';
  }
}

function stopGroup(child) {
  if (!child.pid || exited(child)) return 'ownership of the check process group was lost';
  try {
    process.kill(-child.pid, 'SIGKILL');
    return null;
  } catch (error) {
    child.kill('SIGKILL');
    return 'could not terminate the check process group (' + (error.code ?? 'unknown error') + ')';
  }
}

function runPosixCommand(cmd, { timeoutMs, cwd }) {
  return new Promise((resolve) => {
    let child;
    try {
      child = spawn(cmd, { shell: true, cwd, detached: true, stdio: ['ignore', 'pipe', 'pipe'] });
    } catch (error) {
      resolve({ stdout: '', stderr: '', timedOut: false, startError: error.message, exit: null, cleanupError: null });
      return;
    }
    const output = captureOutput(child);
    let timedOut = false;
    let closed = false;
    let cleanupDeadline;
    let groupPoll;

    function finish({ exit = null, startError = null, cleanupError = null } = {}) {
      clearTimeout(deadline);
      clearTimeout(cleanupDeadline);
      clearInterval(groupPoll);
      releaseCommand(child);
      resolve({ ...output(), timedOut, startError, exit, cleanupError });
    }

    child.on('error', (error) => {
      if (!timedOut) finish({ startError: error.message });
    });
    child.on('close', (code) => {
      closed = true;
      if (!timedOut) finish({ exit: code });
    });
    const deadline = setTimeout(() => {
      timedOut = true;
      const signalError = stopGroup(child);
      // Only the first signal uses a group ID. After the leader can exit, a
      // reused ID is safe to probe for existence but never safe to signal.
      function checkCleanup() {
        if (closed && !signalError && groupGone(child.pid)) finish();
      }
      groupPoll = setInterval(checkCleanup, GROUP_POLL_MS);
      cleanupDeadline = setTimeout(() => {
        finish({ cleanupError: signalError ?? 'check process group termination was not confirmed' });
      }, CLEANUP_MS);
      checkCleanup();
    }, timeoutMs);
  });
}

/**
 * Run a trusted shell command and resolve its exit, bounded stdout and stderr,
 * timeout, and optional startup or cleanup error. The command inherits cwd and
 * environment. A timeout remains a failure after a subsequent exit.
 */
export function runCommand(cmd, options) {
  return process.platform === 'win32' ? runWindowsCommand(cmd, options) : runPosixCommand(cmd, options);
}
