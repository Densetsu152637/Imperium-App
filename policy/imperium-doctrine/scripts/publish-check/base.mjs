// Resolve a first-push base using only configured remotes and local Git data.
const ok = (value) => ({ ok: true, value });
const err = (error) => ({ ok: false, error });

// show-ref --exists distinguishes absence from a ref storage or lookup error.
const REF_MISSING = 2;
const NOT_SYMBOLIC = 1;
const PSEUDO_REF = /^(?:HEAD|[A-Z_]+_HEAD|AUTO_MERGE|MERGE_AUTOSTASH)$/;
const OBJECT_ID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i;
const URL_SETTINGS = /[.](?:url|pushurl|insteadof|pushinsteadof)$/;
const CONTROL = /[\x00-\x1f\x7f]/;
const TRANSPORT = /^([a-z][a-z0-9+.-]*)(::|:\/\/)/i;
const STANDARD_TRANSPORTS = new Set(['file', 'git', 'http', 'https', 'ssh', 'git+ssh', 'ssh+git']);

function readSettings(git) {
  const config = git(['config', '--null', '--get-regexp',
    '^(remote[.].*[.](url|pushurl|fetch|vcs)|url[.].*[.](insteadof|pushinsteadof))$'], { raw: true });
  if (!config.ok) return err('cannot verify configured remotes and URL rewrites for --base');
  return ok(config.value.split('\0').filter(Boolean).map((row) => {
    const separator = row.indexOf('\n');
    return { key: separator < 0 ? row : row.slice(0, separator), value: separator < 0 ? '' : row.slice(separator + 1) };
  }));
}

function standardAddress(address) {
  const transport = TRANSPORT.exec(address);
  return Boolean(address) && (!transport || (transport[2] === '://' && STANDARD_TRANSPORTS.has(transport[1].toLowerCase())));
}

function sameDestination(git, settings, remote) {
  if (!settings.some(({ key, value }) => key === `remote.${remote}.url` && value !== '')) {
    return err(`--base requires a configured fetch URL for remote ${remote}`);
  }

  // get-url writes one URL per line. Check the Git settings separately so a line break cannot be mistaken
  // for a URL separator. Report the remote name since an address may contain credentials.
  const unsafe = settings.some(({ key, value }) => key === `remote.${remote}.vcs`
    || (URL_SETTINGS.test(key) && (CONTROL.test(key) || CONTROL.test(value))));
  if (unsafe) return err(`cannot verify the fetch and push addresses for remote ${remote}`);

  const fetch = git(['remote', 'get-url', '--all', remote], { raw: true });
  const push = git(['remote', 'get-url', '--push', '--all', remote], { raw: true });
  if (!fetch.ok || !push.ok) return err(`cannot resolve the fetch and push addresses for remote ${remote}`);
  const fetchUrls = fetch.value.replace(/\r?\n$/, '').split(/\r?\n/);
  const pushUrls = push.value.replace(/\r?\n$/, '').split(/\r?\n/);
  const urls = [...fetchUrls, ...pushUrls];
  if (urls.some((url) => !standardAddress(url)) || new Set(urls).size !== 1) {
    return err(`the effective fetch and push addresses for remote ${remote} must all match for --base`);
  }
  return ok(null);
}

function mapRef(ref, from, to) {
  const star = from.indexOf('*');
  if (star < 0) return ref === from ? to : null;
  const prefix = from.slice(0, star);
  const suffix = from.slice(star + 1);
  if (!ref.startsWith(prefix) || !ref.endsWith(suffix) || ref.length < prefix.length + suffix.length) return null;
  return to.replace('*', () => ref.slice(prefix.length, ref.length - suffix.length));
}

// Git qualifies abbreviated literal destinations when fetching into a local ref.
// Wildcard destinations are used as written, including any leading refs/ namespace.
function fetchDestination(destination) {
  if (!destination || destination.startsWith('refs/') || destination.includes('*')) return destination;
  return /^(?:heads|tags|remotes)\//.test(destination) ? `refs/${destination}` : `refs/heads/${destination}`;
}

function fetchMappings(settings) {
  return settings.flatMap(({ key, value }) => {
    const name = /^remote[.](.+)[.]fetch$/.exec(key)?.[1];
    if (!name) return [];
    const [source, destination] = value.replace(/^\+/, '').split(':');
    return [{ name, source, destination: fetchDestination(destination) }];
  });
}

function excluded(mappings, name, source) {
  return mappings.some((ref) => ref.name === name && ref.source.startsWith('^')
    && mapRef(source, ref.source.slice(1), '') !== null);
}

function resolveDestination(git, destination) {
  const seen = new Set();
  let ref = destination;
  while (!seen.has(ref)) {
    seen.add(ref);
    const symbolic = git(['symbolic-ref', '--quiet', '--no-recurse', ref], { raw: true });
    if (symbolic.ok) {
      const target = symbolic.value.replace(/\r?\n$/, '');
      if (!target.startsWith('refs/') || !git(['check-ref-format', target]).ok) {
        return err(`cannot verify symbolic fetch destination ${destination}`);
      }
      ref = target;
      continue;
    }
    const exists = git(['show-ref', '--exists', ref]);
    if ((exists.ok && symbolic.status === NOT_SYMBOLIC) || exists.status === REF_MISSING) return ok(ref);
    return err(`cannot verify fetch destination ${destination}`);
  }
  return err(`symbolic fetch destination ${destination} contains a cycle`);
}

function literalDestinations(git, mappings) {
  // Ref enumeration omits dangling aliases, including aliases of the absent topic ref.
  const names = new Set(mappings.map(({ destination }) => destination).filter((name) => name && !name.includes('*')));
  const targets = new Map();
  for (const name of names) {
    const resolved = resolveDestination(git, name);
    if (!resolved.ok) return resolved;
    targets.set(name, resolved.value);
  }
  return ok(targets);
}

function verifyTracking(mappings, targets, remote, branch, trackingRef) {
  const source = `refs/heads/${branch}`;
  const destinations = mappings.filter((ref) => ref.name === remote && ref.destination)
    .map((ref) => mapRef(source, ref.source, ref.destination)).filter((ref) => ref !== null);
  if (excluded(mappings, remote, source) || !destinations.includes(trackingRef)
      || destinations.some((ref) => ref !== trackingRef)) {
    return err(`remote ${remote} must fetch ${source} into ${trackingRef}`);
  }
  for (const mapping of mappings) {
    if (!mapping.destination) continue;
    // Git skips symbolic destinations in wildcard expansion. A literal fetch destination
    // can follow a symbolic ref and write its resolved target.
    const destination = targets.get(mapping.destination) ?? mapping.destination;
    const origin = mapRef(trackingRef, destination, mapping.source);
    if (origin !== null && !excluded(mappings, mapping.name, origin) && (mapping.name !== remote || origin !== source)) {
      return err(`another fetch mapping can write ${trackingRef}`);
    }
  }
  return ok(null);
}

function directCommit(git, ref) {
  const exists = git(['show-ref', '--exists', ref]);
  if (!exists.ok && exists.status === REF_MISSING) return err(`explicit base ${ref} is missing`);
  if (!exists.ok) return err(`cannot inspect explicit base ${ref}`);
  const symbolic = git(['symbolic-ref', '--quiet', '--no-recurse', ref]);
  if (symbolic.ok) return err(`explicit base ${ref} is a symbolic ref`);
  if (symbolic.status !== NOT_SYMBOLIC) return err(`cannot inspect explicit base ${ref}`);
  const names = git(['for-each-ref', '--format=%(refname)', ref]);
  if (!names.ok || !names.value.split('\n').includes(ref)) return err(`cannot find exact explicit base ${ref}`);
  const target = git(['show-ref', '--verify', '--hash', ref]);
  if (!target.ok || !OBJECT_ID.test(target.value)) return err(`cannot resolve explicit base ${ref}`);
  const type = git(['cat-file', '-t', target.value]);
  return type.ok && type.value === 'commit' ? target : err(`explicit base ${ref} must point directly to a commit`);
}

/** Return the exact remote tracking ref and unique merge base, or the reason an explicit first-push check failed. */
export function explicitBase(git, { remote, branch, base, head }) {
  if (typeof base !== 'string' || !base || base.startsWith('-') || base.startsWith('refs/')
      || PSEUDO_REF.test(base) || OBJECT_ID.test(base) || !git(['check-ref-format', `refs/heads/${base}`]).ok) {
    return err('--base requires a literal remote branch suffix');
  }
  const topicRef = `refs/remotes/${remote}/${branch}`;
  const topic = git(['show-ref', '--exists', topicRef]);
  if (topic.ok) return err(`${topicRef} already exists. Omit --base and rerun the update check`);
  if (topic.status !== REF_MISSING) return err(`cannot verify absence of ${topicRef}`);

  const configured = git(['remote']);
  if (!configured.ok) return err('cannot inspect configured remotes for --base');
  const names = configured.value.split('\n');
  if (!names.includes(remote)) return err(`--base requires a configured remote named ${remote}`);
  if (names.some((name) => base.startsWith(`${name}/`))) return err('--base requires a branch suffix without a remote name');
  if (base === branch) return err('--base must name an integration branch distinct from the topic branch');

  const settings = readSettings(git);
  if (!settings.ok) return settings;
  const destination = sameDestination(git, settings.value, remote);
  if (!destination.ok) return destination;

  const ref = `refs/remotes/${remote}/${base}`;
  const mappings = fetchMappings(settings.value);
  const targets = literalDestinations(git, mappings);
  if (!targets.ok) return targets;
  for (const [name, trackingRef] of [[base, ref], [branch, topicRef]]) {
    const tracking = verifyTracking(mappings, targets.value, remote, name, trackingRef);
    if (!tracking.ok) return tracking;
  }

  const tip = directCommit(git, ref);
  if (!tip.ok) return tip;
  // Walk the commit history before using a merge-base result. Git can stop the merge-base
  // search early after finding the candidate, even when earlier commits are unavailable.
  const history = git(['rev-list', '--quiet', tip.value, head]);
  if (!history.ok) return err(`cannot verify complete commit history for ${ref} and the checked-out head`);
  const ancestry = git(['merge-base', '--all', tip.value, head]);
  if (!ancestry.ok || !OBJECT_ID.test(ancestry.value)) {
    return err(`explicit base ${ref} and the checked-out head must have one common merge base`);
  }
  return ok({ ref, commit: ancestry.value });
}
