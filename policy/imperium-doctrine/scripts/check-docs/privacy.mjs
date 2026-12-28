// Docs privacy rules: committed learning holds no email address, secret or real home path; public entry docs also
// reject real home paths.
import { CONFIG } from './config.mjs';

// Windows drive and WSL mount roots have their own boundaries. The file URI branch accepts an optional authority.
const HOME_PATH = /(?:\b[A-Za-z]:[\\/]+Users|\/mnt\/[A-Za-z]\/Users|(?:^|[\s`'"(<\[=#{?&*_])(?:\/(?:Users|home)|file:(?:\/(?!\/)|\/\/(?:[a-z0-9.-]+|\[[0-9a-f:.]+\])?\/)(?:[A-Za-z]:\/Users|Users|home|mnt\/[A-Za-z]\/Users)))[\\/]+([^\\/\s`'")>\]*?#&]+)/gi;
const WEB_LOCATION = /\bhttps?:\/\/[^\s`'"<>()\[\]?#]+/gi;
const PUBLIC_ENTRY_DOCS = new Set(['README.md', ...CONFIG.entryFiles]);

// [label, regex]
const PRIVACY_PATTERNS = [
  ['email address', /[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}/g],
  ['home path', HOME_PATH],
  ['token-like secret', /\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|sk-[A-Za-z0-9_-]{20,}|xox[abprs]-[A-Za-z0-9-]{10,}|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,})/g],
  ['private key', /-----BEGIN [A-Z ]*PRIVATE KEY-----/g],
];
const PLACEHOLDER_USERS = new Set(['user', 'username', 'you', 'me', 'example', 'public', 'default', 'runner']);

function isPlaceholderUser(match, text) {
  const [path, user] = match;
  const next = text[match.index + path.length] ?? '';
  const account = next === '/' || next === '\\' ? user : user.replace(/[.,!?;:]+$/, '');
  return /^[<$%{]/.test(account) || PLACEHOLDER_USERS.has(account.toLowerCase());
}

function homePathMatches(text) {
  // A web URL's pathname is remote. Its query can still contain a local path.
  const localText = text.replace(WEB_LOCATION, (url) => ' '.repeat(url.length));
  return localText.matchAll(HOME_PATH);
}

function hasHomePath(text) {
  return Iterator.from(homePathMatches(text)).some((match) => !isPlaceholderUser(match, text));
}

function hasHomePathWithEscapes(text) {
  if (hasHomePath(text)) return true;
  const decoded = text.replace(/(?:%[0-9a-f]{2})+/gi, (escape) => {
    try {
      return decodeURIComponent(escape);
    } catch {
      return escape;
    }
  });
  return decoded !== text && hasHomePath(decoded);
}

/** Keep a public-entry diagnostic's severity and location while withholding unsafe message text. */
export function publicDiagnosticMessage(file, message) {
  if (!PUBLIC_ENTRY_DOCS.has(file) || !hasHomePathWithEscapes(message)) return message;
  return 'diagnostic contains a home path: replace the account segment with a placeholder';
}

/** Find the one-based lines that contain a home path in a public entry, including decoded Markdown destinations. */
export function publicHomePathLines(file, text, links) {
  if (!PUBLIC_ENTRY_DOCS.has(file)) return new Set();
  const lines = new Set();
  text.split('\n').forEach((line, i) => {
    if (hasHomePathWithEscapes(line)) lines.add(i + 1);
  });
  for (const [line, target] of links) {
    if (hasHomePathWithEscapes(target)) lines.add(line);
  }
  return lines;
}

/** The kind of private data in one line of committed learning, or null. Placeholders and example domains pass. */
export function privacyFinding(line) {
  const text = String(line);
  for (const [what, re] of PRIVACY_PATTERNS) {
    const matches = what === 'home path' ? homePathMatches(text) : text.matchAll(re);
    for (const m of matches) {
      if (what === 'home path' && isPlaceholderUser(m, text)) continue;
      // An SSH remote such as git@github.com:org/repo names a service account, not a person.
      if (what === 'email address' && /^git@/i.test(m[0]) && line[m.index + m[0].length] === ':') continue;
      if (what === 'email address' && /@(?:[A-Za-z0-9-]+\.)*(?:example\.(?:com|org|net)|example|invalid|test|localhost)$/i.test(m[0])) continue;
      return what;
    }
  }
  return null;
}

/** Rule 13: privacy of committed learning. */
export function checkPrivacy(repo) {
  for (const f of CONFIG.privacyFiles) {
    if (!repo.has(f)) continue;
    repo.read(f).split('\n').forEach((line, i) => {
      if (line.includes(CONFIG.privacyMarker)) return;
      const hit = privacyFinding(line);
      if (hit) repo.add('error', f, i + 1, `${hit} in committed learning: redact it (learning/README.md) or mark a documented example with ${CONFIG.privacyMarker}`);
    });
  }
}
