// Render instructions before generating custom agents, so they inherit the same policy as their profiles.
import { posix } from 'node:path';
import { hostSpans } from '../../check-docs/lanes.mjs';

const selection = 'There is no default personality. Only root may load a user-selected file from the [catalogue](catalogue.md) and [voice strength](voice.md). A chat selection takes precedence for this session. With no valid selection use a neutral professional tone.';

function roleInstructions(text, adapter) {
  return text
    .replace(/^The SessionStart hook .*?Never use/m, "Apply the user's [personality selection](../personalities/README.md#selection) only to root's conversation. Never use")
    .replace(/loaded by the host skill control or read from the pack/g, 'loaded from the installed skill or by reading `skills/<name>/SKILL.md` in the Doctrine package')
    .replace('this index, the leaf index or the SessionStart skills index', 'this index or the leaf index')
    .replace('(injected; nothing to read)', '(only when explicitly selected)')
    .replace(/ \(over its listing budget .*?\)/, '')
    .replace(/in the plugin root, which .*?in its links names/, 'in the Doctrine package')
    .replace(/^\| Host tool mapping .*$/m, `| Host tool mapping | [Host adapter](${adapter}) | |`)
    .replace(/^\| Host tool names .*$/m, `| Host tool names | Only the [host adapter](${adapter}) section named in the brief. |`)
    .replace(/your commands are locked .*?never hold a lease/, 'coordinate with root before heavy runs. Use a hardware lock only where available, release it before returning and leave no heavy job running. Never break a lease or message sessions. Never hold a lease');
}

function adapterLinks(text, adapter) {
  return text
    .replace(/: the plugin's \[session start loader\].*?so reread it only when it is absent/, '. Reread it after compaction if absent')
    .replaceAll('[Claude Code](', '[host adapter](')
    .replace(/\((?:\.\.\/|\$\{CLAUDE_PLUGIN_ROOT\}\/)*guides\/host-adapters\.md(#[\w-]+)?\)/g,
      (_, anchor) => `(${adapter}${anchor && anchor !== '#claude-code' ? anchor : ''})`);
}

/** Return the host's instruction text for one Markdown path, retaining the author's shared rules. */
export function portableText(text, path, host) {
  const adapter = posix.relative(posix.dirname(path), host.doc);
  if (path === 'profiles/README.md') {
    return text.replace(/Each profile is a plugin agent .*?means that folder\)\./,
      `Resolve each \`doctrine:<profile>\` through the [host adapter](${adapter}#dispatch-and-agents). If no custom agent is available, give the leaf \`agents/<profile>.md\` or apply that profile directly where dispatch is unavailable. Load the required domain skills explicitly.`);
  }
  if (path === 'guides/host-adapters.md') {
    return text.split('Each host has its own')[0] + `Use the [installed host adapter](${adapter}).\n`;
  }
  if (path === 'personalities/README.md') return text.replace(/There is no default personality\.[\s\S]*?(?=\n## |$)/, selection + '\n');
  const source = path.startsWith('agents/') ? text.replace(/^model: .*\r?\n/m, '') : text;
  const lines = source.split('\n');
  const spans = hostSpans(lines);
  const core = lines.filter((_, i) => !spans[i]).join('\n');
  const routed = /^workflows\/AGENTS\.(root|leaf)\.md$/.test(path) ? roleInstructions(core, adapter) : core;
  return adapterLinks(routed, adapter)
    .replace(/run the fresh-base check given .*?which only reads Git state/, 'run `git merge-base --is-ancestor <base_sha> HEAD` in the assigned checkout (exit 1 warns of drift, other nonzero exits are errors)')
    .replace('; the admit command in the Fresh-base admission (Claude lane) section at the end of this file does both steps', '')
    .replace('Claude Code auto memory', 'host memory where available')
    .replace('a host hook validates it', 'check it manually when the host has no result hook')
    .replace(' (the session-start hook injects a short summary)', '')
    .replace('in the plugin root), shared by every session', 'in a Doctrine checkout if available, otherwise the assigned task record), shared by every session')
    .replace('${CLAUDE_PLUGIN_DATA}', '<host data directory>')
    .replace('AGENTS.md, CLAUDE.md, the two role entrances', 'AGENTS.md and the two role entrances')
    .replace(/ \(for example (Haiku|Sonnet|Opus)\)/g, '');
}
