# Imperium-Tools pin

Role: shared. Lane: claude.

Fix the copied scripts in [Imperium-Tools](https://github.com/Densetsu152637/Imperium-Tools), then update Doctrine to a release tag.

- `node scripts/tools-sync.mjs` checks the checkout against `scripts/imperium-tools.lock.json` offline.
- `node scripts/tools-sync.mjs --verify` also compares the lock with the tag on upstream `main`.
- `node scripts/tools-sync.mjs --version <x.y.z>` copies the release and rewrites the lock after checking that all required roots are present.

The current `0.2.1` pin covers [plan](../plan/README.md), usage-report, and [changelog-assemble](../changelog-assemble/README.md), including the plan and changelog-assemble directories. Starting with `0.3.0`, the scope also requires the context, retire, fresh-base, merge-train, and publish-check entry points and directories, plus `lib/` and `find-program.mjs`. The checker requires every root in the selected scope.

CI also runs the base branch's verifier against the proposed lock. Land support for the expanded scope on each base before proposing the pin change against it.
