# Fast CI for many parallel PRs

Role: shared. Lane: core. Load when: designing or changing CI so that PR-time runs are fast, setting up a merge train, or working with self-hosted runners; the merge steps are in [git publication](../../guides/git-publication.md#merge-train).

With dozens of parallel PRs, each merge into the base makes every other PR stale, and rerunning full CI on each saturates the runners for hours. The design below keeps PR-time runs small and runs the full suite once per train.

## Affected-only PR jobs

- **Changes detection.** A first job lists changed paths (for example `dorny/paths-filter`, or `git diff --name-only` against the merge base) and maps them to affected units: packages, crates, services or doc areas. Reverse dependencies count: a change to a library affects every unit that depends on it (for Cargo, `cargo metadata` or `cargo tree --invert`; for npm workspaces, the workspace graph). Treat changes to shared build files, lockfiles, toolchain pins and `.github/workflows/**` as affecting everything.
- **Skip as success.** Required check names must still report on every PR. Keep each required job running on every PR and skip its steps inside the job (or make a final always-run gate job, `if: always()`, the only required name and have it fail on any `failure` or `cancelled` need). A job skipped by `if:` at job level reports as skipped, which counts as passing for a required check, but a workflow skipped by `paths:` stays pending and blocks the merge.
- **Full runs where freshness matters.** Run everything, ignoring the affected set, on the release train PR, on `push: train/**`, and on `merge_group` where a native merge queue exists. Never run tests on a push to `main` or another base branch ([no tests after a merge](../ci-and-hardware/native-os-ci.md#no-tests-after-merge)). The affected-only run is a fast approximation; the full run is the merge evidence.
- **`push: train/**` is required.** The merge train pushes `train/<timestamp>` branches, and a workflow without that trigger never runs on them, so the train times out with no checks. Add `push: branches: ['train/**']`, without `main`, and keep `pull_request` for PRs; do not add a path filter to the train trigger. Train pushes run on hosted runners only, whatever the train's provenance: an actor check proves who pushed, not whose code is in the branch, and the merge train script refuses fork and non-owner PRs by default but `--allow-forks` exists.

## Fast-fail ordering

Order jobs with `needs:` so cheap checks gate expensive ones: formatting and lint first, then type or build checks, then tests, then slow integration, end-to-end or cross-platform jobs. A failing format check then cancels nothing already running but prevents queuing the heavy jobs. Keep cheap jobs on the fastest runner and set `timeout-minutes` tight on each. Do not chain jobs that are independent, since that lengthens the critical path.

## Warm caches

- **sccache** for Rust builds. Set `RUSTC_WRAPPER=sccache` and `CARGO_INCREMENTAL=0` because incremental Rust compilation prevents sccache from caching those compiler invocations. On hosted GitHub Actions jobs using the GitHub cache backend, set `SCCACHE_GHA_ENABLED=true`. Print `sccache --show-stats` at the end of the job to see hits, misses and non-cacheable calls. For owner-authorized local runs follow the [local Rust CI cache rule](../ci-and-hardware/SKILL.md#local-rust-ci-cache).
- **cargo-nextest** for Rust tests: it runs each test in its own process, in parallel across binaries, and reports slow and flaky tests. It does not run doctests, so keep a separate `cargo test --doc` step (one per workspace, in the full run) or doctests silently stop running.
- Restore package caches and then still run the locked install, as in [control hosted runtime](SKILL.md#control-hosted-runtime). Never cache secrets.

## Self-hosted runner safety

Lessons from running Actions on the owner's own machine. Treat the runner as shared with the owner's work.

- **Isolate the toolchain homes.** Set `CARGO_HOME`, `RUSTUP_HOME`, `UV_CACHE_DIR` and `UV_PYTHON_INSTALL_DIR` to directories under the runner's own folder in the runner's `.env` file. `Swatinem/rust-cache` cleanup deleted the owner's cargo binaries, and `dtolnay/rust-toolchain` runs `rustup default`, which changes the owner's default toolchain, when they share the owner's homes. See FAIL-006 in the [failure catalog](../../learning/failure-catalog-ci.md).
- **PATH order.** On Windows runners put Git Bash before WSL on `PATH`; otherwise `bash` resolves to WSL's `bash.exe` and steps run in the wrong environment.
- **Route narrowly.** Send a PR job to a self-hosted runner only when the PR's author is the owner and its head is in the same repository: check `github.event.pull_request.user.login` (the PR author, not `github.actor`, who can be whoever last pushed or re-ran) equal to the owner and `github.event.pull_request.head.repo.full_name == github.repository`. Same-repository alone is not enough, because Dependabot and any collaborator's branch are same-repository. Everything else runs on hosted runners. Never route `train/**` pushes to a self-hosted runner: they run on hosted runners only.
- **Fork PRs that edit workflows.** A fork PR can change a workflow file and run its code on the runner. Set the repository's fork-PR workflow approval to "Require approval for all external contributors" (Settings, Actions, General), because GitHub's default covers first-time contributors only; then the approval click is the only thing that stops a returning contributor's workflow edit. Keep secrets and the owner's credentials out of the runner's environment.
