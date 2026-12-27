const MAX_CAPTURE = 64 * 1024;

/** Drain both streams and keep only their first 64 KiB. */
export function captureOutput(child) {
  const chunks = { stdout: [], stderr: [] };
  for (const name of Object.keys(chunks)) {
    let remaining = MAX_CAPTURE;
    child[name].on('data', (chunk) => {
      const kept = chunk.subarray(0, remaining);
      if (kept.length === 0) return;
      chunks[name].push(kept);
      remaining -= kept.length;
    });
  }
  return () => Object.fromEntries(Object.entries(chunks).map(([name, kept]) => [
    name, Buffer.concat(kept).toString('utf8'),
  ]));
}

/** Close the runner's own streams and release its event-loop reference to the child. */
export function releaseCommand(child) {
  if (!child) return;
  child.stdout.destroy();
  child.stderr.destroy();
  child.unref();
}
