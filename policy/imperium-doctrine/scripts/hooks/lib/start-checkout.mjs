// One line for the leaf start text: branch, HEAD and how far it is from the upstream as of the last fetch. Branch,
// HEAD and upstream are read from the git files; git is started only when HEAD and upstream differ, to count. No
// fetch. Returns '' outside a repository or when anything cannot be read.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const read = (file) => { try { return fs.readFileSync(file, 'utf8').replace(/\r\n/g, '\n'); } catch { return ''; } };
const SHA = /^[0-9a-f]{40,64}$/;

/** The git folder of the checkout holding `dir`, or ''. */
function gitDir(dir) {
  for (let at = path.resolve(dir); ; at = path.dirname(at)) {
    const dot = path.join(at, '.git');
    if (fs.existsSync(dot)) {
      const link = /^gitdir: (.+)$/m.exec(read(dot));
      return link ? path.resolve(at, link[1].trim()) : dot;
    }
    if (path.dirname(at) === at) return '';
  }
}

function refSha(common, ref) {
  const loose = read(path.join(common, ref)).trim();
  if (SHA.test(loose)) return loose;
  return read(path.join(common, 'packed-refs')).split('\n').find((l) => l.endsWith(` ${ref}`))?.split(' ')[0] ?? '';
}

/** The upstream ref of a branch from the repository config (default fetch refspec), or ''. */
function upstreamRef(common, branch) {
  const config = read(path.join(common, 'config'));
  const at = config.indexOf(`[branch "${branch}"]`);
  if (at < 0) return '';
  const body = config.slice(at).split(/\n(?=\[)/)[0];
  const remote = /^\s*remote\s*=\s*(\S+)/m.exec(body)?.[1];
  const merge = /^\s*merge\s*=\s*refs\/heads\/(\S+)/m.exec(body)?.[1];
  if (!remote || !merge) return '';
  return remote === '.' ? `refs/heads/${merge}` : `refs/remotes/${remote}/${merge}`;
}

/** The line for the checkout at `cwd`, or ''. */
export function checkoutLine(cwd) {
  try {
    if (!cwd) return '';
    const dir = gitDir(cwd);
    if (!dir) return '';
    const link = read(path.join(dir, 'commondir')).trim();
    const common = link ? path.resolve(dir, link) : dir;
    const head = read(path.join(dir, 'HEAD')).trim();
    const branch = /^ref: refs\/heads\/(.+)$/.exec(head)?.[1];
    const sha = branch ? refSha(common, `refs/heads/${branch}`) : head;
    if (!SHA.test(sha)) return '';
    const start = 'Start folder:';
    const short = sha.slice(0, 8);
    if (!branch) return `${start} detached HEAD at ${short}; this may be stale.`;
    const ref = upstreamRef(common, branch);
    const up = ref && refSha(common, ref);
    if (!up) return `${start} branch ${branch} at ${short}, no upstream to compare; this may be stale.`;
    let [ahead, behind] = [0, 0];
    if (up !== sha) {
      [ahead, behind] = execFileSync('git', ['rev-list', '--left-right', '--count', `${sha}...${up}`],
        { cwd, encoding: 'utf8', timeout: 3000, stdio: ['ignore', 'pipe', 'ignore'] }).trim().split(/\s+/).map(Number);
    }
    const name = ref.replace(/^refs\/(remotes|heads)\//, '');
    return `${start} branch ${branch} at ${short}, ${ahead} ahead and ${behind} behind ${name} as of the last fetch; this may be stale.`;
  } catch {
    return '';
  }
}
