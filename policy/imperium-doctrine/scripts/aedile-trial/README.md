# Lane trial for the local implementer

The falsifier of the [local implementer lane](../../skills/dispatch/pool.md#local-implementer-lane). Until a result is recorded, the lane stays at the mechanical fixer.

## Cases

Two sets, chosen before the first run and never swapped after one:

- `pr`: five merged pull requests of under 100 changed lines that have tests.
- `fix`: the CI and review-gate fixes of 10 changed lines or fewer from the measured session.

The cases file stays outside the repository, because it names local checkouts:

```json
{
  "model": "Qwen3.5-9B",
  "cases": [
    { "id": "pr-1", "set": "pr", "repo": "PATH", "base": "SHA", "head": "SHA",
      "brief": "The goal in words, without the answer.", "test": "node --test tests/x.test.mjs",
      "testPaths": ["tests/x.test.mjs"], "setup": "npm ci" }
  ]
}
```

`base` is the commit before the change, `head` the merged one. `testPaths` are copied from `head`; `setup` is optional.

## Procedure

1. `node scripts/aedile-trial.mjs prepare cases.json <dir>`. A case is refused when it is over its size limit, when `testPaths` omits a test or fixture file the change added or edited (under `test`, `tests`, `__tests__`, `fixtures` or `testdata`, or named `*.test.*` or `*.spec.*`), when `setup` or `test` fails on a throwaway copy of `head`, or when its tests pass before any change. A fixture stored elsewhere is not detected: list it in `testPaths`.
2. For each case, one at a time: take the leases, then start one local session under the [trial rule](../../skills/dispatch/pool.md#local-implementer-lane) and the [local-agent controls](../../skills/dispatch/pool.md#local-agents) on `<dir>/<id>` with `<dir>/<id>.brief.md` as the only prompt. Vet its requests. Send no follow-up: the first try is what is measured. Stop the session and release the leases.
3. `node scripts/aedile-trial.mjs score cases.json <dir>`. It restores the test files, runs each test command and writes `<dir>/results.md`.
4. Put the table in the pull request that records the result.

A first-try pass rate under 40% on the `pr` set, or fewer than five scored cases, keeps the lane at the mechanical fixer. The `fix` set is reported beside it. A flagged model is refused.
