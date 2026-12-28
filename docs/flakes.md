# Flake register

Tests that failed and then passed on the same commit with no change. When to rerun is in
[docs/11](11-ci-cd.md#a-red-release-train): a failure with no live entry here is not a reason to.
An entry is made from a pass already seen on the same commit (another run or attempt of that commit,
as `red-runs.mjs` reports under flake) and the log of the failure. Only the job that qualifies is
rerun, but a candidate job that passes on a rerun all the same still needs its failure explained or
registered here before the merge. Fixing the test removes its entry in the same change; an expired
entry goes back to its owner.

| Test ID | Failure signature (the decisive error line) | Frequency (failures over runs, window) | First seen (date, commit) | Owner | Expiry (date or condition) |
| --- | --- | --- | --- | --- | --- |

No entry yet. The one flake among the train runs of 1 to 28 December (`web-e2e (3)`, run
51340061907, 23 December, `release/0.2.548`) passed at its third attempt, but its log names no
failing test, so it has no entry.
