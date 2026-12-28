# Flake register

Tests that failed and then passed on the same commit with no change. A first failure with no entry
here gets one rerun on the same commit; if it passes, add the entry before any further rerun.
Beyond that rerun, rerun only when a live entry's signature matches the failure. Fixing the test
removes its entry in the same change; an expired entry goes back to its owner. How a red release
train uses this: [docs/11](11-ci-cd.md#a-red-release-train).

| Test ID | Failure signature (the decisive error line) | Frequency (failures over runs, window) | First seen (date, commit) | Owner | Expiry (date or condition) |
| --- | --- | --- | --- | --- | --- |

No entry yet. The one flake among the train runs of 1 to 28 December (`web-e2e (3)`, run
51340061907, 23 December, `release/0.2.548`) passed at its third attempt, but its log names no
failing test, so it has no entry.
