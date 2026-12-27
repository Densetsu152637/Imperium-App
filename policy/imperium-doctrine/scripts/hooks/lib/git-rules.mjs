// Best-effort git, publish and infrastructure command analysis for the git guard. See hooks/README.md for the rule
// list. The rules live in git-rules/: specs (option tables), git-state (repository queries), git-subcommands,
// tools (publish and infrastructure commands) and wrappers (shells and command wrappers).
import { limitDeny } from './git-rules/findings.mjs';
import { parseScript } from './shell-parse.mjs';
import { createWordAnalyzer, baseName } from './git-rules/wrappers.mjs';

export { headIsAncestorOf, headIsPushed, refIsTag } from './git-rules/git-state.mjs';
export { baseName };

const MAX_COMMAND_CHARS = 1000000;

// Resolved once: the analyser holds the handler table and recurses into nested command strings through analyzeString.
const analyzeWords = createWordAnalyzer((src, ctx, shell, depth) => analyzeString(src, ctx, shell, depth));

/**
 * A git push or --no-verify in text the parser took as data: the word `git` (not `git-guard`, `git.io`), then only
 * option words (`-C dir`, `--git-dir=x`) before `push`, on one line. Prose such as "use git to push less" does not match.
 */
const HIDDEN_GIT = /\bgit(?:\.exe)?(?![-\w.])(?:[ \t]+-\S+(?:[ \t]+[^\s-]\S*)?)*[ \t]+push\b|--no-verify\b/i;

/**
 * Findings for every simple command of `src`; each command's stdin (heredoc, here-string, pipe) goes with it.
 * Backstop: when text the parser treated as data or arithmetic (a heredoc body or here-string not read as a script,
 * an arithmetic context) contains a git push or --no-verify, the guard cannot be sure that text does not run, so it
 * fails closed with analysis-limit.
 */
function analyzeString(src, ctx, shell, depth) {
  const { cmds, data } = parseScript(src, { shell });
  const findings = cmds.flatMap(({ words, stdin, piped }) => analyzeWords(words, ctx, shell, depth, { stdin, piped }));
  // Line continuations (backslash or backtick before a line break) are joined, then quotes and backslashes are dropped,
  // so `git \<newline>push`, `git "push"` and `git pu\sh` in data count too; prose on separate lines does not.
  const unquoted = (t) => t.replace(/[\\`]\r?\n/g, ' ').replace(/["'\\`]/g, '');
  const hidden = data.some((d) => !d.analysed && HIDDEN_GIT.test(unquoted(d.text)));
  return hidden ? [...findings, limitDeny('a heredoc, here-string or arithmetic text that the guard treats as data contains a git push or --no-verify (data backstop). For messages that mention a push, write them to a file with the file tool, not a heredoc, then git commit -F <file> or gh pr create --draft --body-file <file>')] : findings;
}

/**
 * Evaluate a shell command line.
 * @param {string} command the command line
 * @param {{ shell?: 'bash' | 'powershell', isLeaf?: boolean, cwd?: string, headIsPushed?: Function, intakeMessage?: string }} [ctx]
 *   evaluation context
 * @returns {{ level: 'deny' | 'ask', rule: string, message: string } | null} the strongest finding, or null
 */
export function evaluateGitCommand(command, ctx = {}) {
  const text = String(command ?? '');
  if (!text) return null;
  if (text.length > MAX_COMMAND_CHARS) return limitDeny(`the command is longer than ${MAX_COMMAND_CHARS} characters (size limit)`);
  const findings = analyzeString(text, ctx, ctx.shell === 'powershell' ? 'powershell' : 'bash', 0);
  return findings.find((f) => f.level === 'deny') ?? findings.find((f) => f.level === 'ask') ?? null;
}
