// How a remote is named in the log: enough to recognise it, without credentials and without local folders.

const LONGEST = 200;
const lastPart = (path) => path.split(/[\\/]+/).filter(Boolean).at(-1) ?? '';

/**
 * `https://user:token@host/owner/repo.git?x` becomes `https://host/owner/repo.git`. A local path keeps only its last
 * name, because the folders above it can name a person. Any other form is reduced to its kind.
 */
export function cleanRemote(url) {
  const cleaned = describe(String(url));
  // Control characters must not reach a terminal.
  return cleaned.replace(/[\u0000-\u001f\u007f-\u009f]/g, '?').slice(0, LONGEST);
}

function describe(url) {
  const helper = /^([a-z0-9+.-]+)::/i.exec(url);
  if (helper) return `${helper[1]}::`;
  const scheme = /^([a-z][a-z0-9+.-]*):\/\/([^/?#]*)([^?#]*)/i.exec(url);
  if (scheme) {
    const [, name, authority, path] = scheme;
    if (name.toLowerCase() === 'file') return `local:${lastPart(path)}`;
    // A password written with a raw `/` leaves its rest in the path: then only what follows the last `@` is kept.
    const host = authority.slice(authority.lastIndexOf('@') + 1);
    return path.includes('@') ? `${name}://${path.slice(path.lastIndexOf('@') + 1)}` : `${name}://${host}${path}`;
  }
  const isWindowsPath = /^[a-z]:[\\/]/i.test(url);
  const scp = isWindowsPath ? null : /^(?:[^/\\]*@)?([^/\\:@]+):(.+)$/.exec(url);
  return scp ? `ssh:${scp[1]}:${scp[2].split(/[?#]/)[0]}` : `local:${lastPart(url)}`;
}
