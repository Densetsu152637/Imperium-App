// Resolve the trusted plugin location inside Node so that shell quoting and variable syntax
// do not depend on the user's Windows or Unix command processor.
const launcher = (script, invoke, onError) => {
  const load = `import(require('node:url').pathToFileURL(require('node:path').join(process.env.PLUGIN_ROOT,'scripts/hooks/${script}.mjs')).href).then(m=>m.${invoke})`;
  return `node -e "${onError ? `Promise.resolve().then(()=>${load}).catch(${onError})` : load}"`;
};

// The guard's own modules did not load, so this text cannot use them. It denies a command that names Git or gh (quotes,
// escapes and line breaks removed), carries an encoded script, or cannot be read. Other commands are left to the host.
// It holds no double quote, dollar sign or percent sign, which a command processor would interpret.
const gitStartupFailure = [
  "()=>{let input='',timer;",
  "const guarded=/git|\\bgh\\b|(powershell|pwsh)[^]*\\s-e/i;",
  "const harmless=()=>{try{const i=JSON.parse(input).tool_input,c=i.command??i.cmd;",
  "return c.trim()&&[c,c.replace(/[\\x22\\x27\\x5c\\x60\\x5e\\r\\n]/g,'')].every(t=>guarded.test(t)===false)}catch{return false}};",
  "const reply=()=>{clearTimeout(timer);process.stdin.destroy();if(harmless())return;",
  "process.stdout.write(JSON.stringify({hookSpecificOutput:{hookEventName:'PreToolUse',permissionDecision:'deny',permissionDecisionReason:",
  "'DOCTRINE-DENY:guard-startup: Packaged shell guard could not start, so the command did not run. ",
  "Reinstall the Doctrine pack from a terminal outside this agent and restart the host.'}}))};",
  "timer=setTimeout(reply,3000);process.stdin.setEncoding('utf8').on('data',d=>{input+=d}).on('end',reply).on('error',reply)}",
].join('');

/** Build the local Codex plugin hook or an Antigravity template for explicit user installation. */
export function hookFiles(host) {
  if (!['codex', 'antigravity'].includes(host.id) || host.hooks.mode !== 'native') return [];
  const codex = host.id === 'codex';
  const command = codex ? launcher('git-guard', "runGitGuard('codex')", gitStartupFailure) : 'node "<absolute-pack-path>/scripts/hooks/git-guard.mjs" --host antigravity';
  const handler = codex ? { type: 'command', command, timeout: 20 } : { command };
  const hooks = { PreToolUse: [{ matcher: host.hooks.matcher, hooks: [handler] }] };
  if (codex) {
    const edit = { type: 'command', command: launcher('owner-edit-gate', 'runOwnerEditGate()'), timeout: 10 };
    hooks.PreToolUse.push({ matcher: '^apply_patch$', hooks: [edit] });
    const matcher = '^(Bash|PowerShell|mcp__filesystem__(read_file|read_text_file|list_directory|search_files))$';
    const hint = { type: 'command', command: launcher('context-hint', "runContextHint('codex')"), timeout: 10 };
    const output = { type: 'command', command: launcher('context-output', "runContextHook('codex')"), timeout: 10 };
    hooks.PreToolUse.push({ matcher, hooks: [hint] });
    hooks.PostToolUse = [{ matcher, hooks: [output] }];
    const restore = { type: 'command', command: launcher('context-restore', "runContextRestore('codex')"), timeout: 10 };
    hooks.SessionStart = [{ matcher: '^compact$', hooks: [restore] }];
    const stop = { type: 'command', command: launcher('codex-stop', 'runResultGate()'), timeout: 20 };
    const queue = { type: 'command', command: launcher('request-queue', "runRequestQueue('codex')"), timeout: 10 };
    hooks.UserPromptSubmit = [{ hooks: [queue] }];
    hooks.Stop = [{ hooks: [queue] }];
    hooks.SessionStart.push({ matcher: '^(startup|resume|clear|compact|fork)$', hooks: [queue] });
    hooks.SubagentStop = [{ matcher: '^doctrine-[a-z0-9-]+$', hooks: [stop] }];
  }
  return [[codex ? 'hooks/hooks.json' : 'hooks.example.json', JSON.stringify(codex ? { hooks } : { 'doctrine-git': hooks }, null, 2) + '\n']];
}
