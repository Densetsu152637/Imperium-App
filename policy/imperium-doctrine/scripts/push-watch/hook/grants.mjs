// One-time grants, as far as the log needs them: would a grant have covered the refs that strict rules refuse?
// A grant is one JSON file: {schema, session, remoteDigest, ref, commit, created, expires}, times in milliseconds.
// `remoteDigest` is the SHA-256 of the push URL, so that a URL with a password never lies in the folder, and `commit` is
// the object id Git reports for the ref (zeros for a deletion). Nothing in this version writes a grant.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const SCHEMA = 'doctrine-push-grant/1';
const LONGEST_LIFE_MS = 2 * 60 * 1000;
const MOST_FILES = 200;
const LARGEST_FILE = 4096;

export const remoteDigest = (url) => createHash('sha256').update(url).digest('hex');

function readGrant(file) {
  try {
    const { size } = fs.statSync(file);
    const grant = size <= LARGEST_FILE ? JSON.parse(fs.readFileSync(file, 'utf8')) : null;
    return grant?.schema === SCHEMA ? { ...grant, file } : null;
  } catch {
    return null; // gone, claimed by another push, or not a grant
  }
}

const isLive = ({ created, expires }, now) =>
  Number.isFinite(created) && Number.isFinite(expires) && created <= now && now < expires && expires - created <= LONGEST_LIFE_MS;

/** Take one grant out of use. Only one of several pushes at the same moment can succeed. */
function claim(file) {
  const taken = `${file}.${process.pid}.used`;
  try {
    fs.renameSync(file, taken);
    fs.rmSync(taken, { force: true });
    return true;
  } catch {
    return false;
  }
}

/**
 * True when every given update has its own live grant; those grants are then used up. When one is missing, none is used.
 * @param {string} folder
 * @param {{session: string|undefined, url: string, updates: {ref: string, newId: string}[], now: number}} push
 */
export function useGrants(folder, { session, url, updates, now }) {
  if (!session || !fs.existsSync(folder)) return false;
  const digest = remoteDigest(url);
  const live = fs.readdirSync(folder).filter((name) => name.endsWith('.json')).slice(0, MOST_FILES)
    .map((name) => readGrant(path.join(folder, name)))
    .filter((grant) => grant && isLive(grant, now) && grant.session === session && grant.remoteDigest === digest);
  const matches = updates.map(({ ref, newId }) => live.find((grant) => grant.ref === ref && grant.commit === newId));
  return matches.every(Boolean) && matches.map(({ file }) => claim(file)).every(Boolean);
}
