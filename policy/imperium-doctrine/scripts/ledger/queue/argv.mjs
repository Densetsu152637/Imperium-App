// Argument rules of `ledger.mjs queue`, shared by the command and the git guard; no imports, since the guard runs often.

const VALUE_FLAGS = ['--session', '--host', '--ended'];

/** Split arguments into positionals and flags. Returns { pos, flags }, or { error } for a flag without its value. */
export function parseQueueArgs(argv) {
  const pos = [];
  const flags = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (VALUE_FLAGS.includes(a)) {
      if (!argv[i + 1]) return { error: `${a} needs a value` };
      flags[a.slice(2)] = argv[++i];
    } else if (a === '--all' || a === '--json') flags[a.slice(2)] = true;
    else pos.push(a);
  }
  return { pos, flags };
}

/** True when the arguments only read the queue. */
export const onlyLists = (argv) => parseQueueArgs(argv).pos?.[0] === 'list';
