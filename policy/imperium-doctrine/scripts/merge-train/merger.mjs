// Squash-merge step of the merge train: merges a green train's PRs in order and stops when the base moves.

// Squash-merges a green train's PRs in order. `d` supplies tryRun, sleep, log, summary and the options, so tests can
// stub gh and git. Before the first merge, and after every merge, the remote base must be exactly where it should be:
// the SHA the train was cut from, then each PR's own merge commit. Anything else means someone else merged, so the
// tested train no longer describes the base: stop and merge nothing more.
export function makeMerger(d) {
  const { o, tryRun, sleep, log, summary } = d;
  const remoteBase = () => {
    const r = tryRun('git', ['ls-remote', o.remote, `refs/heads/${o.base}`], { cwd: o.checkout });
    return r.ok ? r.out.split(/\s+/)[0] : null;
  };
  const stop = (n, status, reason, rest) => {
    summary.stopped = { status, pr: n, reason, notMerged: rest };
    log(`stopping at PR #${n}: ${status}: ${reason}`);
    return false;
  };
  return async function mergeAll(res) {
    let expected = res.baseSha;
    for (let i = 0; i < res.mergedPrs.length; i++) {
      const n = res.mergedPrs[i];
      const rest = res.mergedPrs.slice(i);
      const cur = remoteBase();
      if (cur !== expected) return stop(n, 'base moved', `${o.base} is ${cur}, expected ${expected}`, rest);
      let r;
      for (let attempt = 0; attempt < 4; attempt++) {
        r = tryRun('gh', ['pr', 'merge', String(n), '--repo', o.repo, '--squash', '--match-head-commit', res.heads[n]]);
        if (r.ok || !/Base branch was modified/i.test(r.out) || attempt === 3) break;
        await sleep(5000 * (attempt + 1));
        const again = remoteBase();
        if (again !== expected) return stop(n, 'base moved', `${o.base} is ${again} before a retry, expected ${expected}`, rest);
      }
      if (!r.ok) return stop(n, 'merge failed', r.out.split('\n')[0], rest);
      let oid = null;
      for (let t = 0; t < 4 && !oid; t++) {
        const v = tryRun('gh', ['pr', 'view', String(n), '--repo', o.repo, '--json', 'mergeCommit']);
        try { oid = JSON.parse(v.out).mergeCommit?.oid || null; } catch { oid = null; }
        if (!oid) await sleep(2000);
      }
      // A successful `gh pr merge` can mean only that the PR joined a merge queue. Without its merge commit it is not
      // merged, and nothing of it may be retired.
      if (!oid) return stop(n, 'base moved', 'merge commit not reported (the PR may only be queued); cannot confirm the merge', rest);
      summary.merged.push(n);
      summary.mergedHeads = { ...summary.mergedHeads, [n]: res.heads[n] };
      log(`merged PR #${n}`);
      // Our squash must sit directly on the base we tested against: a foreign commit that landed between the check
      // above and the merge would make the tip equal our merge commit while the combination went untested.
      const parent = tryRun('gh', ['api', `repos/${o.repo}/commits/${oid}`, '--jq', '.parents[0].sha']);
      if (!parent.ok || parent.out.trim() !== expected) {
        return stop(n, 'base moved', `merge commit ${oid} has parent ${parent.ok ? parent.out.trim() : 'unknown'}, expected ${expected}`, rest.slice(1));
      }
      let now = null;
      for (let t = 0; t < 4; t++) {
        now = remoteBase();
        if (now === oid) break;
        await sleep(2000);
      }
      if (now !== oid) return stop(n, 'base moved', `${o.base} is ${now} after the merge, expected ${oid}`, rest.slice(1));
      expected = oid;
    }
    return true;
  };
}
