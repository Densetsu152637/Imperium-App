# Imperium-Tools pin

Role: shared. Lane: claude.

Fix the copied scripts in [Imperium-Tools](https://github.com/Densetsu152637/Imperium-Tools), then update Doctrine to a release tag.

- `node scripts/tools-sync.mjs` checks the checkout against `scripts/imperium-tools.lock.json` offline.
- `node scripts/tools-sync.mjs --verify` also compares the lock with the tag on upstream `main`.
- `node scripts/tools-sync.mjs --version <x.y.z>` copies the release and rewrites the lock after checking that all required roots are present.

The current `0.5.0` pin covers [plan](../plan/README.md), usage-report, [changelog-assemble](../changelog-assemble/README.md), context, retire, fresh-base, merge-train and publish-check, each entry point with its directory where one exists, plus `lib/` and `find-program.mjs`; fix these in Imperium-Tools, not here. Pins below `0.3.0` use the narrower set of plan, usage-report and changelog-assemble with their directories. The checker requires every root in the selected scope.

CI also runs the base branch's verifier against the proposed lock. Land support for the expanded scope on each base before proposing the pin change against it.
