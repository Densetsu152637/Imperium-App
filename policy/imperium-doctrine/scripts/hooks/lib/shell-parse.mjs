// Quote-aware command splitter for Bash and PowerShell command lines (best-effort, not a full shell parser).
// parseShell(src, { shell }) returns simple commands as arrays of unquoted words; parseCommands(src, { shell }) also
// returns what each command reads on stdin (heredoc and here-string bodies) and whether a pipe feeds it, so a shell
// that reads its script from stdin can be analysed. Separators are `&& || ; | & newline ( )`, `$(...)` and backtick
// substitutions (also inside double quotes and `${...}`, and in the body of a heredoc with an unquoted delimiter); in
// PowerShell `{` and `}` also separate, so the commands of a script block are analysed. Comments (`#`, PowerShell
// `<# #>`) are skipped. Backslash is an escape only before shell-special characters (so Windows paths survive); in
// PowerShell, backtick is the escape character instead.
//
// Structure: a scanner state `st` ({ text, n, ps, i, cmds, heredocs }) is threaded through small readers, one per
// quoting form, and `scanList` walks a command list. `scanList` hands each character to CHAR_HANDLERS, a table built
// once at module load; a handler returns true when it consumed the character, else the character is a literal.

/**
 * The word that stands for a bash process substitution `<(...)`: the commands inside are analysed, and a shell or
 * `source` that reads its script from it is denied (its text is not known).
 */
export const PROCESS_SUBSTITUTION = '\u0000<(process-substitution)';

const BASH_ESCAPABLE = new Set([' ', '\t', '"', "'", '\\', '$', '`', ';', '&', '|', '(', ')', '<', '>', '#', '!', '*', '?', '[', ']', '{', '}', '~', '\n']);

/**
 * Read the bodies of the heredocs opened on the previous line, up to each delimiter line, into their stdin holders.
 * A body whose delimiter is unquoted is expanded by bash, so its substitutions are scanned as commands.
 */
function readHeredocBodies(st) {
  const { text, n } = st;
  for (const h of st.heredocs.splice(0)) {
    const lines = [];
    while (st.i < n) {
      let j = text.indexOf('\n', st.i);
      if (j < 0) j = n;
      const line = text.slice(st.i, j).replace(/\r$/, '');
      st.i = Math.min(j + 1, n);
      if ((h.strip ? line.replace(/^\t+/, '') : line) === h.delim) break;
      lines.push(h.strip ? line.replace(/^\t+/, '') : line);
    }
    h.holder.text = lines.join('\n');
    if (!h.quoted && !st.ps) scanSubstitutions(st, h.holder.text);
  }
}

/** Scan `body` (expanded text: heredoc body) for `$( )`, backtick and `${ }` substitutions; their commands join st.cmds. */
function scanSubstitutions(st, body) {
  const sub = { ...st, text: body, n: body.length, i: 0, heredocs: [] };
  while (sub.i < sub.n) {
    const c = body[sub.i];
    if (c === '\\') {
      sub.i += 2;
    } else if (c === '$' && body[sub.i + 1] === '(') {
      sub.i += 2;
      scanList(sub, ')');
    } else if (c === '$' && body[sub.i + 1] === '{') {
      sub.i += 2;
      readParamExpansion(sub);
    } else if (c === '`') {
      sub.i++;
      scanList(sub, '`');
    } else {
      sub.i++;
    }
  }
}

/**
 * Bash `${...}` (after `${`): returns the raw text up to the matching `}`. Quotes are honoured and the substitutions
 * inside (`${x:-$(cmd)}`) are scanned as commands.
 */
function readParamExpansion(st) {
  const { text, n } = st;
  const start = st.i;
  let depth = 1;
  while (st.i < n) {
    const c = text[st.i];
    if (c === '}' && --depth === 0) {
      st.i++;
      break;
    }
    if (c === '\\') st.i += 2;
    else if (c === "'") { st.i++; readSingle(st); }
    else if (c === '"') { st.i++; readDouble(st); }
    else if (c === '`') { st.i++; scanList(st, '`'); }
    else if (c === '$' && text[st.i + 1] === '(') { st.i += 2; scanList(st, ')'); }
    else if (c === '$' && text[st.i + 1] === '{') { st.i += 2; depth++; }
    else st.i++;
  }
  return `\${${text.slice(start, st.i)}`;
}

/**
 * What a command substitution (`$( )` or a backtick) leaves in its word: its text is scanned as commands, and the word
 * keeps a `$`, so a word built from one (`gi$(echo t)`) reads as an expansion, like `$VAR`.
 */
const SUBST_MARK = '$';

/** Body of a double-quoted string (opening quote consumed); command substitutions inside are scanned. */
function readDouble(st) {
  const { text, n, ps } = st;
  let s = '';
  while (st.i < n) {
    const c = text[st.i];
    if (c === '"') {
      if (ps && text[st.i + 1] === '"') {
        s += '"';
        st.i += 2;
        continue;
      }
      st.i++;
      return s;
    }
    if (!ps && c === '\\') {
      const nx = text[st.i + 1];
      if (nx === '"' || nx === '\\' || nx === '$' || nx === '`') {
        s += nx;
        st.i += 2;
      } else if (nx === '\n') {
        st.i += 2;
      } else {
        s += c;
        st.i++;
      }
      continue;
    }
    if (ps && c === '`') {
      s += text[st.i + 1] ?? '';
      st.i += 2;
      continue;
    }
    if (c === '$' && text[st.i + 1] === '(') {
      st.i += 2;
      scanList(st, ')');
      s += SUBST_MARK;
      continue;
    }
    if (!ps && c === '`') {
      st.i++;
      scanList(st, '`');
      s += SUBST_MARK;
      continue;
    }
    s += c;
    st.i++;
  }
  return s;
}

/** Body of a single-quoted string (opening quote consumed); '' is a quote in PowerShell. */
function readSingle(st) {
  const { text, n, ps } = st;
  let s = '';
  while (st.i < n) {
    const c = text[st.i];
    if (c === "'") {
      if (ps && text[st.i + 1] === "'") {
        s += "'";
        st.i += 2;
        continue;
      }
      st.i++;
      return s;
    }
    s += c;
    st.i++;
  }
  return s;
}

// PowerShell here-string body (after the opening line break): ends at a line that starts with q@.
// Single-quoted bodies are data; double-quoted bodies still run $( ) subexpressions.
function readHereString(st, q) {
  const { text, n } = st;
  let s = '';
  while (st.i < n) {
    if (text[st.i - 1] === '\n' && text[st.i] === q && text[st.i + 1] === '@') {
      st.i += 2;
      return s;
    }
    const c = text[st.i];
    if (q === '"' && c === '`') {
      s += text[st.i + 1] ?? '';
      st.i += 2;
    } else if (q === '"' && c === '$' && text[st.i + 1] === '(') {
      st.i += 2;
      scanList(st, ')');
    } else {
      s += c;
      st.i++;
    }
  }
  return s;
}

const ANSI_C_SIMPLE = { a: '\x07', b: '\b', e: '\x1b', E: '\x1b', f: '\f', n: '\n', r: '\r', t: '\t', v: '\v' };
/** Numeric ANSI-C escapes: letter after the backslash to [pattern of its digits, radix]; octal has no letter. */
const ANSI_C_NUMERIC = { x: [/^[0-9A-Fa-f]{1,2}/, 16], u: [/^[0-9A-Fa-f]{1,4}/, 16], U: [/^[0-9A-Fa-f]{1,8}/, 16] };

/** Decode one escape of a bash $'...' string at st.i (the backslash); returns the decoded text and advances st.i. */
function readAnsiCEscape(st) {
  const { text } = st;
  const e = text[st.i + 1];
  const numeric = ANSI_C_NUMERIC[e];
  const digits = numeric ? numeric[0].exec(text.slice(st.i + 2, st.i + 10)) : /^[0-7]{1,3}/.exec(text.slice(st.i + 1, st.i + 4));
  if (digits) {
    st.i += (numeric ? 2 : 1) + digits[0].length;
    const code = Number.parseInt(digits[0], numeric ? numeric[1] : 8);
    return code <= 0x10ffff ? String.fromCodePoint(code) : '';
  }
  if (e === 'c' && st.i + 2 < st.n) {
    st.i += 3;
    return String.fromCharCode(text.charCodeAt(st.i - 1) & 0x1f);
  }
  st.i += 2;
  return ANSI_C_SIMPLE[e] ?? e;
}

/** Body of a bash $'...' string (opening quote consumed), with its backslash escapes decoded. */
function readAnsiC(st) {
  const { text, n } = st;
  let s = '';
  while (st.i < n) {
    const c = text[st.i];
    if (c === '\\' && st.i + 1 < n) {
      s += readAnsiCEscape(st);
      continue;
    }
    if (c === "'") {
      st.i++;
      return s;
    }
    s += c;
    st.i++;
  }
  return s;
}

/** The delimiter word after `<<` or `<<-`, with quotes and backslashes removed; `quoted` when any part was quoted. */
function readHeredocDelimiter(st) {
  const { text, n } = st;
  while (text[st.i] === ' ' || text[st.i] === '\t') st.i++;
  let d = '';
  let quoted = false;
  while (st.i < n && !/[\s;&|()<>]/.test(text[st.i])) {
    const c = text[st.i];
    if (c === "'" || c === '"') {
      const q = c;
      quoted = true;
      st.i++;
      while (st.i < n && text[st.i] !== q) d += text[st.i++];
      st.i++;
    } else if (c === '\\') {
      quoted = true;
      st.i++;
    } else {
      d += c;
      st.i++;
    }
  }
  return { delim: d, quoted };
}

/**
 * The current command of a command list: `cur` is the word being read (null between words); redirect targets are
 * dropped via `dropNext`, and a here-string target (`stdinNext`) goes to `stdin`. `stdin` holds { text } holders for
 * what the command reads on stdin (heredoc holders are filled when their body is read); `piped` marks a command fed by
 * `|` (or by `< <(...)`, whose text is not known either). Both stay pending across empty commands (`a |\n b`,
 * `<<EOF cmd`) until a command has words. `fromFile` marks a `<` target, `afterGroup` a frame right after `)`.
 */
const newFrame = () => ({
  words: [], cur: null, dropNext: false, stdinNext: false, fromFile: false, stdin: [], piped: false, paren: 0, afterGroup: false,
});

function endWord(f) {
  if (f.cur === null) return;
  // `writes` collects output redirect targets; a `>` between `[[` and `]]` compares strings and writes nothing.
  if (f.outNext && !f.inTest) f.writes.push(f.cur);
  if (!f.dropNext && (f.cur === '[[' || f.cur === ']]')) f.inTest = f.cur === '[[';
  f.outNext = false;
  if (f.stdinNext) {
    const holder = { text: f.cur };
    f.stdin.push(holder);
    f.data.push(holder);
  }
  else if (f.dropNext && f.fromFile && f.cur === PROCESS_SUBSTITUTION) f.piped = true;
  else if (!f.dropNext) f.words.push(f.cur);
  f.dropNext = false;
  f.stdinNext = false;
  f.fromFile = false;
  f.cur = null;
}

function endCmd(st, f) {
  endWord(f);
  if (f.words.length) {
    st.cmds.push({ words: f.words, stdin: f.stdin, piped: f.piped });
    f.stdin = [];
    f.piped = f.pipedAll;
  } else if (f.afterGroup && (f.stdin.length || f.piped)) {
    // `( ... ) <<EOF`: the heredoc feeds the subshell; `)` stands for the group so the body is analysed.
    st.cmds.push({ words: [')'], stdin: f.stdin, piped: f.piped });
    f.stdin = [];
    f.piped = false;
  }
  f.words = [];
  f.dropNext = false;
  f.stdinNext = false;
  f.fromFile = false;
  f.afterGroup = false;
}

const append = (f, s) => { f.cur = (f.cur ?? '') + s; };
/** A leading file-descriptor number (`2>`) belongs to the redirection, not to a word. */
const dropFdWord = (f) => { if (f.cur !== null && /^\d+$/.test(f.cur)) f.cur = null; };

/** Space, tab, CR: end the current word. */
function onBlank(st, f) {
  endWord(f);
  st.i++;
  return true;
}

/** Newline: end the command and skip pending heredoc bodies. */
function onNewline(st, f) {
  endCmd(st, f);
  st.i++;
  readHeredocBodies(st);
  return true;
}

function onSemicolon(st, f) {
  endCmd(st, f);
  st.i++;
  return true;
}

/** `&`: `&>`/`&>>` redirect both streams; otherwise `&` and `&&` separate commands. */
function onAmpersand(st, f) {
  const { text } = st;
  if (text[st.i + 1] === '>') {
    endWord(f);
    st.i += text[st.i + 2] === '>' ? 3 : 2;
    f.dropNext = true;
    f.outNext = true;
  } else {
    endCmd(st, f);
    st.i += text[st.i + 1] === '&' ? 2 : 1;
  }
  return true;
}

/** `|`, `||`, `|&`: pipeline or list separators; a pipe feeds the next command. */
function onPipe(st, f) {
  endCmd(st, f);
  const orList = st.text[st.i + 1] === '|';
  st.i += orList || st.text[st.i + 1] === '&' ? 2 : 1;
  f.piped = !orList || !!f.pipedAll;
  return true;
}

/** PowerShell `{` and `}`: script-block bounds, so the block's commands are analysed on their own. */
function onBrace(st, f) {
  if (!st.ps) return false;
  endCmd(st, f);
  st.i++;
  return true;
}

/**
 * Bash arithmetic, after its opener: `$((` / `((` / `for ((` up to `))`, or `$[` up to `]` (`close`). Inside it
 * `<<` is a shift, never a heredoc (see inArithmetic); substitutions still run.
 */
function readArithmetic(st, f, close = ')') {
  st.arith = (st.arith ?? 0) + 1;
  const start = st.i;
  scanList(st, close);
  st.data.push({ text: st.text.slice(start, st.i) });
  if (close === ')' && st.text[st.i] === ')') st.i++;
  st.arith--;
  f.cur = f.cur ?? '';
}

/** An open array subscript in the current word (`a[1<<2]=x`): bash evaluates it as arithmetic. */
const OPEN_SUBSCRIPT = /^[A-Za-z_][A-Za-z0-9_]*\[[^\]]*$/;

/** True inside any bash arithmetic context: `$(( ))`, `(( ))`, `for (( ))`, `$[ ]` or an array subscript. */
const inArithmetic = (st, f) => st.arith > 0 || (!st.ps && OPEN_SUBSCRIPT.test(f.cur ?? ''));

function onOpenParen(st, f) {
  // An unquoted `((` outside arithmetic is arithmetic wherever it stands (`(( ))`, `if ((`, `while ((`, `! ((`,
  // `for((`, ...). If bash read it as two subshells instead, the words are still analysed as commands; only `<<`
  // is taken as a shift, so nothing is hidden.
  if (!st.ps && st.text[st.i + 1] === '(' && !(st.arith > 0)) {
    endWord(f);
    st.i += 2;
    readArithmetic(st, f);
    f.cur = null;
    return true;
  }
  endCmd(st, f);
  f.paren++;
  st.i++;
  return true;
}

function onCloseParen(st, f) {
  endCmd(st, f);
  if (f.paren > 0) f.paren--;
  st.i++;
  f.afterGroup = true;
  return true;
}

/**
 * `<` and `>`: PowerShell block comments (`<# #>`), here-strings (`<<<`), heredocs (`<<`, `<<-`) and plain
 * redirections. A here-string or heredoc body becomes the command's stdin; other redirect targets are dropped.
 */
function onRedirect(st, f, c) {
  const { text } = st;
  if (st.ps && c === '<' && text[st.i + 1] === '#') {
    endWord(f);
    const end = text.indexOf('#>', st.i + 2);
    st.i = end < 0 ? st.n : end + 2;
  } else if (c === '<' && text[st.i + 1] === '<' && inArithmetic(st, f)) {
    // A shift inside arithmetic.
    append(f, '<<');
    st.i += 2;
  } else if (!st.ps && text[st.i + 1] === '(' && !inArithmetic(st, f)) {
    // Process substitution: its commands run; the word stands for a file whose text is not known. The commands of
    // an output substitution `>(...)` read that unknown text on stdin, so its first command counts as piped.
    st.i += 2;
    scanList(st, ')', { piped: c === '>' });
    append(f, PROCESS_SUBSTITUTION);
  } else if (c === '<' && text.startsWith('<<<', st.i)) {
    dropFdWord(f);
    endWord(f);
    st.i += 3;
    f.stdinNext = true;
  } else if (c === '<' && text.startsWith('<<', st.i)) {
    dropFdWord(f);
    endWord(f);
    st.i += 2;
    const strip = text[st.i] === '-';
    if (strip) st.i++;
    const { delim, quoted } = readHeredocDelimiter(st);
    if (delim) {
      const holder = { text: '' };
      f.stdin.push(holder);
      st.data.push(holder);
      st.heredocs.push({ delim, strip, quoted, holder });
    }
  } else {
    dropFdWord(f);
    endWord(f);
    st.i++;
    const plainIn = c === '<' && !/[<&|>]/.test(text[st.i] ?? '');
    if (text[st.i] === c || text[st.i] === '&' || text[st.i] === '|' || (c === '<' && text[st.i] === '>')) st.i++;
    f.dropNext = true;
    f.outNext = c === '>';
    f.fromFile = plainIn;
  }
  return true;
}

/**
 * `@'` / `@"` followed by a line break: a PowerShell here-string, at the start of a word or after an assignment or
 * operator glued to it (`$s=@'`, `$a+@'`, `x,@'`).
 */
function onAt(st, f) {
  const { text, n, ps } = st;
  if (!(ps && (f.cur === null || /[=+,]$/.test(f.cur)) && (text[st.i + 1] === "'" || text[st.i + 1] === '"') && /^[ \t]*\r?\n/.test(text.slice(st.i + 2, st.i + 40)))) return false;
  const q = text[st.i + 1];
  st.i += 2;
  while (st.i < n && text[st.i] !== '\n') st.i++;
  st.i++;
  const body = readHereString(st, q);
  st.data.push({ text: body });
  append(f, body);
  return true;
}

function onSingleQuote(st, f) {
  st.i++;
  append(f, readSingle(st));
  return true;
}

function onDoubleQuote(st, f) {
  st.i++;
  append(f, readDouble(st));
  return true;
}

/** Backtick: PowerShell escape, or a bash command substitution. */
function onBacktick(st, f, c) {
  if (st.ps) {
    const nx = st.text[st.i + 1];
    // A line continuation (`\n or `\r\n) joins the lines and adds no word.
    if (nx === '\n' || nx === undefined) st.i += 2;
    else if (nx === '\r' && st.text[st.i + 2] === '\n') st.i += 3;
    else {
      st.i += 2;
      append(f, nx);
    }
  } else {
    st.i++;
    scanList(st, '`');
    f.cur = (f.cur ?? '') + SUBST_MARK;
  }
  return true;
}

/** `$`: `$(...)` substitution, `$'...'` (bash), `${...}` or a literal dollar. */
function onDollar(st, f, c) {
  const { text, n } = st;
  const nx = text[st.i + 1];
  if (nx === '(' && text[st.i + 2] === '(' && !st.ps) {
    st.i += 3;
    readArithmetic(st, f);
  } else if (nx === '[' && !st.ps) {
    // Legacy arithmetic `$[ expr ]`.
    st.i += 2;
    readArithmetic(st, f, ']');
  } else if (nx === '(') {
    st.i += 2;
    scanList(st, ')');
    f.cur = (f.cur ?? '') + SUBST_MARK;
  } else if (nx === "'" && !st.ps) {
    st.i += 2;
    append(f, readAnsiC(st));
  } else if (nx === '{' && !st.ps) {
    st.i += 2;
    append(f, readParamExpansion(st));
  } else if (nx === '{') {
    const j = text.indexOf('}', st.i);
    const end = j < 0 ? n : j + 1;
    append(f, text.slice(st.i, end));
    st.i = end;
  } else {
    append(f, c);
    st.i++;
  }
  return true;
}

/** Backslash escape (bash only): line continuation, an escaped special character, or a literal backslash. */
function onBackslash(st, f, c) {
  if (st.ps) return false;
  const nx = st.text[st.i + 1];
  if (nx === '\n') {
    st.i += 2;
  } else if (nx !== undefined && BASH_ESCAPABLE.has(nx)) {
    append(f, nx);
    st.i += 2;
  } else {
    append(f, c);
    st.i++;
  }
  return true;
}

/** `#` at the start of a word: a comment to the end of the line. */
function onHash(st, f) {
  if (f.cur !== null) return false;
  while (st.i < st.n && st.text[st.i] !== '\n') st.i++;
  return true;
}

/** Character to handler: (st, frame, char) => true when the character was consumed. */
const CHAR_HANDLERS = new Map([
  [' ', onBlank], ['\t', onBlank], ['\r', onBlank],
  ['\n', onNewline],
  [';', onSemicolon],
  ['&', onAmpersand],
  ['|', onPipe],
  ['(', onOpenParen],
  [')', onCloseParen],
  ['<', onRedirect], ['>', onRedirect],
  ['@', onAt],
  ["'", onSingleQuote],
  ['"', onDoubleQuote],
  ['`', onBacktick],
  ['$', onDollar],
  ['\\', onBackslash],
  ['#', onHash],
  ['{', onBrace], ['}', onBrace],
]);

/** Walk one command list until its terminator (a backtick or `)` for a substitution) or the end of the text. */
function scanList(st, term, opts = {}) {
  const f = newFrame();
  f.data = st.data;
  f.writes = st.writes;
  f.inTest = st.arith > 0; // `(( a > b ))` compares numbers
  f.pipedAll = !!opts.piped;
  f.piped = f.pipedAll;
  let brackets = 0;
  while (st.i < st.n) {
    const c = st.text[st.i];
    if ((term === '`' && c === '`') || (term === ')' && c === ')' && f.paren === 0) || (term === ']' && c === ']' && brackets === 0)) {
      st.i++;
      endCmd(st, f);
      return;
    }
    // In `$[ ]` nested brackets (`$[ a[1] << 2 ]`) are balanced before the closing one.
    if (term === ']' && (c === '[' || c === ']')) brackets += c === '[' ? 1 : -1;
    if (!CHAR_HANDLERS.get(c)?.(st, f, c)) {
      append(f, c);
      st.i++;
    }
  }
  endCmd(st, f);
}

/**
 * Split a command line into simple commands, with what each reads on stdin.
 * @param {string} src the command line
 * @param {{ shell?: 'bash' | 'powershell' }} [opts] dialect; bash by default
 * @returns {{ words: string[], stdin: { text: string }[], piped: boolean }[]} each command's unquoted words, the
 *   heredoc and here-string bodies it reads, and whether a pipe feeds it
 */
export function parseCommands(src, opts = {}) {
  const text = String(src ?? '');
  return parseScript(text, opts).cmds;
}

/**
 * Split a command line into simple commands, and list the text the parser treated as data or arithmetic.
 * @param {string} src the command line
 * @param {{ shell?: 'bash' | 'powershell' }} [opts] dialect; bash by default
 * @returns {{ cmds: { words: string[], stdin: { text: string }[], piped: boolean }[], data: { text: string, analysed?: boolean }[] }}
 *   the commands (see parseCommands) and the data spans: heredoc bodies, here-strings and arithmetic text. A heredoc
 *   or here-string holder is shared with its command's `stdin`; the analyser sets `analysed` when it reads it as a script.
 */
export function parseScript(src, opts = {}) {
  const text = String(src ?? '');
  const st = { text, n: text.length, ps: opts.shell === 'powershell', i: 0, cmds: [], heredocs: [], arith: 0, data: [], writes: [] };
  scanList(st, null);
  return { cmds: st.cmds, data: st.data, writes: st.writes };
}

/**
 * Split a command line into simple commands.
 * @param {string} src the command line
 * @param {{ shell?: 'bash' | 'powershell' }} [opts] dialect; bash by default
 * @returns {string[][]} each command as its unquoted words
 */
export const parseShell = (src, opts = {}) => parseCommands(src, opts).map((c) => c.words);
