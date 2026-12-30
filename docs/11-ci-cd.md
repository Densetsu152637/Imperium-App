# 11 — CI/CD and releases

All workflows live in `.github/workflows/`. Logic lives in `scripts/ci/`, so the same commands
run locally and in CI. Third-party actions are pinned to full commit SHAs; Dependabot proposes
updates.

## Workflows

| Workflow            | Trigger                                              | Purpose                                       |
| ------------------- | ---------------------------------------------------- | --------------------------------------------- |
| `ci.yml`            | Pull requests (none into `release/<version>`; drafts run detect, lint and docs only), pushes to `train/**`, merge queue, nightly on `experimental`; no push to `main` or `experimental` | Required checks; `CI gate`, `CI gate (experimental)` or `CI gate (staging)`, depending on the event |
| `cache-warm.yml`    | Pushes to `experimental` that touch Rust code, the lockfile or the toolchain; by hand | Saves the Rust caches pull requests restore; gates nothing |
| `build.yml`         | Called by release workflows and `bundle-check.yml` only | Builds desktop bundles and CLI archives (all OSes, or the ones its `os` input names; `arch: x64` limits it to the x86-64 bundles) |
| `release.yml`       | Tags `v*` (for example `v0.4.0`, `v0.5.0-beta.1`)    | Main-channel GitHub Release                   |
| `experimental.yml`  | A push to `experimental` (docs-only commits build nothing), manual run on it | Experimental-channel GitHub pre-release, each OS built and published on its own once the release pull request's CI passed it; the stability markers |
| `nightly.yml`       | Daily, manual run | The resource-cap and script-worker measurements and the relay protocol fuzz run (informational) |
| `cursus-fixture.yml` | Release-train pull requests into `experimental` or `main` that touch the Cursus fixture or its runtime dependencies | Synthetic Cursus runtime launch and chat on Windows and Linux |
| `presence-e2e.yml`  | Called by `ci.yml` when plugin approval changes and on temporary merge-train pushes, manual run | Plugin approval end to end with the OS presence check |
| `advisories.yml`    | Weekly, manual run, pull requests that change it | `cargo deny check advisories` over the whole lock file, and an issue for each new GitHub security advisory on a Monty crate |
| `github-live.yml`   | Weekly, manual run, same-repository pull requests that change it | Read-only check of the GitHub client against the real API (informational) |
| `skill-corpus.yml`  | Weekly, manual run, same-repository pull requests that change the skill loader or its tests | Runs the skill loader over a fresh checkout of the public skills repository (needs the network; informational) |
| `searxng-live.yml`  | Manual run, same-repository pull requests that change the SearXNG pin, launcher, install code or scripts | The managed local SearXNG on three operating systems: the spike against a fake engine, and the real install (informational) |
| `phone.yml`         | Paused by default. When enabled, matching pull requests outside `release/<version>` and manual runs | Builds the phone app's Android debug APK and an iOS simulator app and launches each on an emulator and a simulator (see [Mobile](#mobile)) |
| `lookup-packs.yml`  | Weekly, manual run, same-repository pull requests that change the lock, the builders or the workflow | Builds the real lookup packs from their pinned upstream artifacts, twice, and checks they are identical and answer lookups (informational) |

### Checks (`ci.yml`)

Jobs run when their input code exists (detected by `scripts/ci/detect.sh`). Each base branch gets
one CI gate that waits for the checks its merge rule requires.

**Documentation-only changes on a green base skip the build and test jobs.** `detect.sh` lists
the paths a pull request or merge group changes against its base with their status (the same
comparison the presence check uses, without rename detection) and sets `docs_only=true` when every
one is a Markdown file under `docs/` that was added or modified. Nothing builds from or tests
against `docs/`. Everything else is code: other Markdown (`policy/` is compiled into crates with
`include_str!`, `crates/*/schemas/prompts/` is read by tests, crate READMEs can be pulled into
rustdoc, a root `AGENTS.md` is read as project notes), other files under `docs/`, root files and
licences, `.github/**`, `scripts/**` and `harnesses/**`. So is any deletion or type change, and a
rename, which reads as a delete and an add, even within `docs/`.

It then asks `scripts/ci/base-green.sh` whether the commit the change branched from (the merge
base of the base branch and the head, from GitHub's compare API) passed CI. `base_green=true` when
that commit's own `CI gate` check run completed with success (a docs change stacked on a feature
branch), or when it has no finished `CI gate` of its own and exactly one pull request into the same
base branch was merged as that commit, whose `CI gate` on its head completed with success: every
commit on `experimental` is a pull request merged after its gate passed. No finished gate means
none, one still running, or only cancelled ones. Pushes to `experimental` do not cancel a running
CI (`cancel-in-progress` is false), but a queued run is cancelled when a newer push supersedes it,
and a gate that was only cancelled never reached a verdict, so the pull request's gate decides.
Only `CI gate` and `CI gate (experimental)` count. `CI gate (release train)`, on older commits, covers node checks only.
`CI gate (staging)` applies only to temporary merge-train pushes. A gate with any run not yet
completed counts as pending. A failed or timed-out gate (even beside a passed one), a cancelled or
pending pull request gate, no single matching pull request and any API error give
`base_green=false`. The job reads these with the default token and `checks: read` and
`pull-requests: read`. Only `docs_only=true` with `base_green=true` sets `code=false`; any other
docs-only change runs the full checks. Before this rule docs-only changes always skipped; the
base-green condition is the owner's: a docs-only change is green because the code it sits on is.

On a pull request or merge group the `detect` step runs `scripts/ci/detect-bootstrap.sh`. The
change's own `detect.sh` reports which parts exist and whether the presence test applies, so a
change that adds a part or widens the presence paths gets its own answer; it runs without a base
commit for the API and so says `code=true`. Then `detect.sh` and `base-green.sh` from `BASE_SHA`
(`git show`) decide `code`, `docs_only` and `base_green`, and only those three lines are appended
(GitHub Actions keeps the last value of a repeated output), so a change cannot rewrite its own
classification; a change to `detect.sh` is not documentation under the base's rules either. When
the base commit cannot be read, has no `base-green.sh` (it predates this rule), or its `detect.sh`
fails or leaves one of the three out, the appended lines are `code=true`, `docs_only=false` and
`base_green=false`: the full checks. `scripts/ci/test-detect-bootstrap.sh` tests this. A push to
`main` or `experimental`, a base that cannot be read, an empty diff and a path git has to quote (a non-ASCII name) all give `code=true`: the rule fails
open to more checks. `detect` prints the classification and the first non-docs change in the log
and the step summary.

With `code=false`, `rust`, `deny`, `script-worker`, `limits`, `limits-dbus`, `confine (ubuntu-24.04)`, `web`,
`python`, `python-cas`, `harnesses` and `presence-e2e` do not run; `docs`, `workflows`, `source branch` and
the `CI gate` always do. The `CI gate` (`scripts/ci/gate.sh`, given `toJSON(needs)`) fails when
`detect`, `docs`, `workflows` or `source branch` did not succeed, when `detect` gave `code=false`
without both `docs_only=true` and `base_green=true`, and when a build or test job did not succeed
although its code exists and `code=true`, or ran when it should have been skipped. A job the gate
does not list must succeed, or be skipped on the fast path. `scripts/ci/test-detect.sh` checks the
classification on a scratch repository against a stand-in for `gh` whose JSON goes through the real
`jq`, and `scripts/ci/test-gate.sh` checks the gate; both need `jq`. Any new job that builds or
tests code must gate on `needs.detect.outputs.code == 'true'` and be added to the list in
`gate.sh` with the `detect` output that says its code exists: `test-gate.sh` reads each one-line
`if:` of `ci.yml` that asks for `code == 'true'` and fails, naming the job, when the two differ.

**Standardised tests on one OS gate a pull request into `experimental`** (owner decisions 2026-12-15 and
2026-12-20; the experimental line iterates faster). See "Merge rule on a pull request into `experimental`" below.

**One OS leg suffices on a pull request into `experimental`.** Merging `experimental` into `main`, the nightly run and the merge queue need every leg of every OS green, as before. The OS-specific job
families are `rust`, `script-worker`, `limits`, `python-cas` and `presence-e2e`; every other job
(`docs`, `web`, `python`, `deny`, `workflows`, `harnesses`, `server`, ...) is OS-independent. On a pull request
into `experimental` only some of them gate (below); on every other event all of them must pass.

**Phone and macOS tests are paused indefinitely.** Only restore a suite on the owner's explicit
instruction. Set its Actions repository variable to `owner-enabled`. An unset variable or a
boolean `true` leaves the suite paused. The switches apply to pull requests, trains, scheduled
checks and manual runs, including the checks used for a release.

- `IMPERIUM_MACOS_TESTS` controls macOS test and cache matrices, presence, SearXNG, the CLI PATH
  and disk image tests, and macOS bundle checks. Distribution builds, entitlement checks, signing
  and notarisation remain independent. A stable release still requires successful Linux and
  Windows CI and bundles. It omits the macOS download without macOS CI evidence. Experimental
  macOS publishing also requires `MACOS_EXPERIMENTAL_BUILDS=true`.
- `IMPERIUM_PHONE_TESTS` controls the mobile workflow and dedicated phone cases in the shared
  Rust, Node and browser suites. iOS also requires the macOS switch. Protocol generation, shared
  permission and redaction checks, and Android distribution signing remain active. CI passes
  the phone decision to shared test scripts as `true` or `false`. The inventory check compares
  every enabled Rust test against the selected partitions.

The macOS test descriptions below apply only when the owner restores that suite. Those legs
report results without blocking Linux or Windows. A failed or abandoned matrix still requires
every expected Linux and Windows leg to be present and green. On Linux-only changes where
`lint` already covers Linux, `clippy` has no extra leg and the gate requires `lint` to pass.

The gate jobs have distinct names:

| Event | `CI gate` (`gate`) | `CI gate (experimental)` (`gate-any-os`) |
| ----- | ------------------ | ---------------------------------------- |
| Pull request into `experimental` | skipped | runs |
| Pull request into `release/<version>` | no run | no run |
| Push to `train/**` | runs as `CI gate (staging)` with every applicable job and OS leg | skipped |
| Everything else (pull request into `main`, push, merge queue) | runs: needs every job, every leg (`scripts/ci/gate.sh`) | skipped |

The names differ on purpose. Branch protection on `main` requires `CI gate`; GitHub counts a skipped
job as success, so a skipped twin of the same name would satisfy the requirement before the real
gate (which waits for every leg, macOS included when enabled) has a check run at all. The only check called
`CI gate` is the full gate, which is never skipped on `main`-base events. `experimental` has no
protection, and nothing requires `CI gate (experimental)`; tooling that watches an
experimental-base pull request reads that name (and ignores the skipped `CI gate`). `base-green.sh`
reads both names and ignores skipped runs.

`gate-any-os` needs only the gating OS-independent jobs (checked by `gate.sh`, with `OS_FAMILIES` naming the
families to leave out and `INFORMATIONAL` the jobs that do not gate; see the merge rule below) and then runs `scripts/ci/gate-any-os.sh`, which polls this run's job list
through the API (`actions: read`, the workflow's own read-only `GITHUB_TOKEN`) every 30 seconds. A
family passes the moment one of its legs succeeds, and the slower or stuck legs are not waited for:
they keep running and report as information. A family fails when all its legs have finished and none
succeeded; the job's 130-minute timeout bounds a family that never gets a green leg. Only like-for-like
legs (the same test on different OSes) form a family: `rust`, `script-worker`, `limits`, `python-cas`
and the presence headless probes. The Linux-only presence end-to-end test (`presence e2e (linux)`, 120
minutes) is not a leg of that family but a required job that must succeed. `scripts/ci/test-gate-any-os.sh`
(no network, no `jq`) and the `OS_FAMILIES` cases of `test-gate.sh` check both halves.

### Kani proofs and protected paths

`kani.yml` proves the command screen's form readers (`scripts/ci/kani-mutants.sh`); it informs and
does not gate. A proof says little if the bounds or assumptions under it can be narrowed unseen, so
two guards protect them.

- **CI gate.** The `source branch` job fails a pull request whose `kani::unwind`, `kani::assume`,
  `kani::stub` or `kani::stub_verified` constructs, or `use` lines naming kani, differ from the
  base, in any Rust file, unless it has the label `kani-review`. `scripts/ci/kani-guard.sh` compares
  each construct whole (all its lines, without comments and layout) with the name of its function,
  so moving a harness to another file is no change. The base branch's copy of the script runs;
  `scripts/ci/test-kani-guard.sh` tests it. Pushes, the merge queue and scheduled runs have no pull
  request and skip it. The workflow file itself comes from the pull request, so a change to this
  step in `ci.yml` needs a reviewer's eye. Bounds set outside Rust source (Kani options in the
  script or a manifest) and the bodies of stub functions are not compared.
- **Path guard.** `.doctrine/protected-paths` lists the proofs, the screen's property, oracle and
  corpus tests, the fuzz targets, both Kani scripts and itself, one glob per line. It is read by
  Imperium Doctrine's `PreToolUse` hook, which is to refuse `Edit`, `Write`, `NotebookEdit` and
  `apply_patch` on a matching path by implementer subagents; the root agent and other roles are not
  affected. The hook does not see writes made by shell commands, so it prevents accidents only: CI
  and review are the real gate. A repository without the file has no guard.

### Temporary merge-train pushes

Doctrine pushes the combined commit to a temporary `train/**` branch. Every push runs
`CI gate (staging)` with the applicable jobs across all hosted OS legs, including Rust lint and the
presence suite. Even a docs-only diff runs the full suite. The workflow uses read-only repository
permissions and suppresses diagnostic artifact uploads for these pushes. Publishing and
stability markers still run on their existing events.

### Node PRs into a release train

A node pull request into `release/<version>` starts no hosted CI, and the train's own pull request
into `experimental` or `main` runs the full tests; a push of a release branch starts and publishes
nothing. The workflows do this with `branches-ignore: ['release/**']` or a job condition. A pull
request moved from a release train to another branch starts `ci.yml` for its new base (`edited`).

This repository's release trains hold up to 64 pull requests.

**What merges an ordinary node pull request.** With no hosted CI on it, the evidence is local: under
`merge_evidence: local-proof`, a verified local-proof receipt plus a converged critic, both on the
exact head being merged. The maintainer merging checks the receipt; no workflow does. The setting and
its full conditions are in Doctrine's merge evidence rule
(`policy/imperium-doctrine/skills/git-publication/SKILL.md`); `hosted-ci` requires a hosted gate,
which these pull requests do not start. A check that has already failed on that head blocks the
merge. A failure reported after the merge is fixed forward or reverted on the train.

A pull request into a release train starts no hosted gates, a security change included. A security
change therefore enters the train only after an independent review and local proof on its exact
head; the hosted gates run on the train's own pull request, which does not merge until they are
read. A security change outside a train targets `experimental` and waits for its own gates on the
exact head.

The train's pull request also runs **the protocol check**, `bash scripts/check-rust.sh protocol`, a
step of the `lint` job: it removes `packages/protocol/src/generated`, runs the tests of the
`imperium-protocol` crate (they write the types, tool schemas and method names) and fails on any
difference from what is checked in, including a file whose type no longer exists, which the full Rust
suite alone would not notice.

`scripts/ci/detect-train.sh` (the base branch's copy) still recognises paths that decide or enforce
authority. It only tells people: when a train's pull request into
`experimental` touches such a path (or its changes cannot be read) and has no `security` label, the
gate raises a warning and the job summary says that it needs a security review and a merge by hand.
The gate does not fail and no further suites start. Maintainers merge security PRs by hand after
critic review.

A release train's own pull request (`release/*` into `experimental` or `main`) runs the full suites
whatever paths changed and with or without the `security` label, and does not take the one-OS rule
below: `rust`, `script-worker` and `limits` need Linux and Windows green, `deny`,
`confine (ubuntu-24.04)`, `sandbox-noble` and `limits-dbus` gate, and so does the Linux presence
test when it applies. A missing, skipped or cancelled job does not pass. Into `main` every job
gates, macOS included when enabled.

A security change that goes straight to `experimental` or `main`, outside a train, keeps the full
requirement described below.

### Cursus CPU fixture

The Cursus fixture workflow checks out the event's merge commit and builds the fixture checked
into that revision. Cargo uses the workspace lockfile. The workflow has read-only repository
access and uses no secrets. A CPU-only fixture must answer the launcher's loopback
`/health` check and one chat request using synthetic input. The server reports the copy's
executable and working directory. On Windows the test checks file sharing before and after
shutdown. A native library lookup on Windows and Linux checks that the fixture resolves a
sentinel beside the original executable and cannot resolve it from the approved copy.
The runtime and policy unit tests run in the regular Rust suite.

### Merge rule on a pull request into `experimental`

The owner's rule (2026-12-20): a pull request into `experimental` merges when the **standardised tests**
pass on **one OS**, normally hosted Linux: the unit and integration suites plus lint and format. Bundles, release
builds, the end-to-end journeys, the limits jobs and the other OSes run after the merge (the push to
`experimental` runs everything, Windows included, then `experimental.yml` builds). Security-boundary pull
requests keep Windows and Linux both green. `experimental` into `main`, and tags, need everything green,
macOS included when enabled.

| Job | On a pull request into `experimental` |
| --- | --- |
| `detect`, `lint`, `docs`, `workflows`, `source branch` | Gate |
| `rust`, `script-worker` (the family: one green leg), `python-cas` (when its paths change) | Gate; Linux only, plus Windows when the paths or the label call for it |
| `web` (lint, typecheck, unit tests, build, when the interface changes), `python` (media sidecar tests), `python-media-models` (the real speech pipeline, when the media sidecar changes), `harnesses` (harness tests) | Gate |
| `limits`, `confine (ubuntu-24.04)`, `sandbox-noble`, `limits-dbus`, `presence-e2e`, `deny`, `remote-proto-fuzz`, `server image`, `web-e2e`, the bundle check | Run and report; do not gate and are not waited for |

`gate-any-os` therefore needs only `detect`, `lint`, `docs`, `workflows`, `web`, `python`,
`python-media-models`, `harnesses` and `source`; `gate.sh` is given the others as `OS_FAMILIES` (judged by `gate-any-os.sh`) and `INFORMATIONAL`
(not judged). The gate's last step (`scripts/ci/gate-report.sh`) names in its job summary, and as
warnings, every job of the run that failed, was cancelled or hit its time limit, and those that had not
finished when the gate decided; it changes no result.

**Windows legs on such a pull request.** `detect.sh` sets `windows=true` when the change touches
`crates/imperium-{limits,pty,sandbox,tools,local,script-worker}/`, `apps/desktop/src-tauri/`, `Cargo.toml`,
`rust-toolchain.toml`, `.cargo/`, `deny.toml`, `scripts/ci/`, `scripts/check-rust.sh`, `scripts/limited.sh` or
`.github/workflows/`, or the pull request carries the `security` label. The `rust`, `limits` and `script-worker`
matrices then add `windows-latest`; otherwise they run Linux only (`script-worker` keeps its aarch64 Linux leg). A Windows
leg that runs because of the paths is informational (one green leg still gates). Pushes, merge groups, pull requests
into `main` and tags always run Windows; macOS reports only when enabled.

**The `security` label.** Adding or removing a label re-runs CI (the `pull_request` types include `labeled` and
`unlabeled`), so detect sees it and runs the Windows legs. A labelled pull request has `gate-any-os.sh` require a
green Linux leg (any `ubuntu` leg) **and** a green Windows leg of `rust`, `script-worker`, `limits` and
`python-cas`, a missing or failed leg of either OS failing the gate, and also require `confine (ubuntu-24.04)`,
`sandbox-noble`, `limits-dbus` and, when it applies, the Linux presence test. The script also reads the pull
request's labels live (`pull-requests: read`) and fails closed when it cannot: a label added after the run started
makes the gate fail until CI re-runs on it. `test-gate-any-os.sh` has the cases.

**Base changes.** Changing a pull request's base, by hand or by GitHub when a merged train branch is
deleted, re-runs CI and the bundle check (the `pull_request` types include `edited`), so a pull request
that leaves a release train is checked for its new base. The head keeps the old base's check runs until
the new ones appear, among them a skipped `CI gate (experimental)`, which is not a pass: merge into
`experimental` only on a successful `CI gate (experimental)` from a run started after the change.
`edited` also fires on title and body edits, which therefore restart the run, a train's full suites
included. They are not filtered out, because a skipped `CI gate` would satisfy `main`'s protection.

**Draft pull requests** run `detect`, `lint`, `docs`, `workflows` and `source branch`. The gate passes a draft
on those, since a draft cannot merge; marking it ready for review (`ready_for_review`) starts the full run, which
replaces the draft's. The bundle check does not run on drafts either.

**Lint first.** On an ordinary pull request and a train push, `lint` (`scripts/check-rust.sh lint`:
`cargo fmt --check` package by package, since one command for the whole workspace is too long for
Windows, and clippy on Linux) runs first; `clippy`, `rust`, `limits` and `script-worker` wait for it,
so a lint failure is reported in minutes and the long legs are skipped. On a release or main run (a
release train's own pull request, a pull request into `main`) `lint` skips all its steps and succeeds
at once, so nothing waits (`detect`'s `lint_first`). The `clippy` job runs the same script beside the
tests on the OS legs `lint` does not cover: Windows and macOS, and Linux too when `lint` does nothing.
The `rust` job runs neither check again (`IMPERIUM_SKIP_LINT`). On a pull request into
`experimental` the `clippy` legs are informational, except that a `security` pull request requires
the Windows leg and a release train's own pull request the Linux and Windows legs.
It is the fast-fail stage of PR #525
(`ci/speed-merge-queue`) without its affected-crate detection, sccache, nextest or local-runner routing; the
owner's PC takes no jobs.

**Path filters on a pull request into `experimental`** (merge groups, the nightly run and pull requests into `main` run every job whose code exists):
`python-cas` runs only for `sidecars/cas/`, `sidecars/cas.lock.json`, `scripts/sync-cas.mjs` (and its test), `scripts/check-python.sh`, `scripts/limited.sh`, `scripts/ci/detect.sh` and
`ci.yml`; `web` and `web-e2e` only for `apps/desktop/`, `packages/`, `package.json`, `pnpm-lock.yaml`,
`pnpm-workspace.yaml`, `scripts/check-web.sh`, `scripts/ci/detect.sh` and `ci.yml`, with Chromium **and** WebKit
both kept (WebKit is Tauri's engine on Linux and macOS). `remote-proto-fuzz` runs for the crate, its fuzz script,
`detect.sh` and `ci.yml`; a lockfile or toolchain change alone leaves it to the nightly run. The path lists live
in `detect.sh` and are tested in `test-detect.sh`; keep them complete when a script the job runs through changes.

**Rust tests.** `scripts/check-rust.sh` runs them with cargo-nextest (pinned in `ci.yml`; install it
locally with `cargo install --locked cargo-nextest@0.9.152`), each test in its own process, with the
test groups in `.config/nextest.toml`. `cargo test` runs what nextest cannot: `imperium-protocol`
(its tests write several types into one file, which needs one process), the three programs with their
own `main` (`terminal`, `held_exec`, `unit_ledger`) and the doc tests. In CI the run is split into
shards (`IMPERIUM_TEST_SHARD`); shard 1 also has all of the above and runs
`scripts/ci/check-test-inventory.py`, which fails unless the nextest partitions and
`imperium-protocol` together list exactly the enabled tests from `cargo test`. The `rust` job has two shards
per OS (`rust (ubuntu-22.04, 1)` and `, 2)`); `gate-any-os` counts an OS green only when both are.

Each sharded Rust job summarizes Cargo test builds and nextest execution separately.
See the [build and reuse audit](ci/build-and-reuse.md) for the baseline and comparison procedure.

**Cache writes.** Every `Swatinem/rust-cache` step of a pull-request workflow has `save-if` for
`experimental` and `main` only, so pull requests restore the shared cache and never write one (the
repository's cache quota is 10 GB and pull-request caches evicted the ones every run reads).
`cache-warm.yml` writes the caches the `lint`, `rust` and `limits` jobs restore: on a push to
`experimental` that touches Rust code, the lockfile or the toolchain, or by dispatch there, with
`cache-on-failure`, so a red job still saves; the `rust` job builds the tests also after a red clippy,
so that the saved cache holds what tests need. The two sides meet through `shared-key`
(`scripts/ci/test-toolchain-pin.sh` checks it). The nightly CI run and the Experimental builds write
theirs as before. `rust-toolchain.toml` pins an exact Rust release, which every workflow installs;
bump both together, so a new release does not empty the cache by itself.

### Nightly (`nightly.yml`)

Informational work moved off the pull-request path: the resource-cap measurements (a workspace build and a headless
Chromium session, `scripts/ci/limits-measure.sh`), the script worker's cold-start, size and memory measurements in a
release build on Linux x86-64, Linux aarch64 and Windows (`MEASURE` lines in the run summary; the one assertion,
a 2 second cold-start floor, catches a broken worker), and the 10-minute relay protocol fuzz run. It runs daily on the
default branch and by hand; a failing job is a red run.

### Formatting before a push

Run `bash scripts/install-hooks.sh` once in a clone. It copies the tracked hooks of `.githooks/`
into the shared Git directory and sets `core.hooksPath` to that copy, which covers every linked
worktree, also one on a branch cut before the hooks. Run it again after `.githooks/` changes.

The pre-push hook checks the Rust formatting of every commit about to be sent (not of the working
tree) with the toolchain its `rust-toolchain.toml` names, one package at a time because
`cargo fmt --all` is too long a command for Windows, and refuses the push when a file is not
formatted. It also refuses a push it cannot check, such as an object it cannot read; when Git gives it
no ref (everything up to date) it checks `HEAD`. It is POSIX `sh`, so a `bash` or `sort` earlier on
`PATH` than Git's own (Windows System32) is not used. It builds nothing and takes about a minute on this repository. It leaves the pushed commit's `.cargo` configuration out, so that pushing a commit never runs its code through a cargo alias or setting. It does not reach
Dependabot or cloud sessions; the `lint` job stays the check of record.
`scripts/ci/test-pre-push.sh` tests it, including a linked worktree and a branch without the hook;
the `docs` job runs it on every pull request.

### Idle capacity

A background verification class is added only if the computer has the room. `node
scripts/idle-sample.mjs sample --out <file>` writes one line a minute (busy cores, committed memory,
GPU use) for eight days; `report <file>` gives the idle core-hours by hour of day and applies the
rule, fixed on 28 December 2026 before the first sample: **add the class only if at least 4 hours a
day have 12 or more idle cores**, on the median day of at least a week. An hour with fewer than 45
samples does not count. No week of samples has been taken yet.

### Timing local verification

`scripts/measure-local-verify.mjs` times warm against fresh local verification. Nothing has been
timed yet. It builds for hours, so run it only on an otherwise idle computer:

1. Take one exclusive cpu lease for the whole run, and stop other builds.
2. In a clean checkout on an up-to-date toolchain (`rustup update`, the channel of
   `rust-toolchain.toml` as CI installs it), with `sccache` and `cargo-nextest` on `PATH`.
3. `node scripts/measure-local-verify.mjs run --work <dir> --out <results.json>`, with `<dir>` a
   scratch folder on the repository's disk (it holds the worktrees and build folders, which are
   removed afterwards). `--only edit`, `full`, `incremental` or `parallel` runs one group and adds
   to the same file, replacing the rows of a case run again and keeping the higher peak; a file of
   another commit or toolchain is refused. `list` shows the rows.
4. `node scripts/measure-local-verify.mjs report <results.json>` gives the table with each row's
   command and cache state (compiler wrapper, incremental setting and, for sccache, its counts and
   full statistics), the toolchain, peak committed memory and the go rule.

Whatever the computer's cargo config names, only the rows called sccache use a compiler wrapper.
Each of those runs its own sccache server (port 4227) on an empty cache under `<dir>`, warmed by the
same commands on the unedited commit in another worktree; the computer's own cache is not touched.

The go rule, fixed before timing: a pool is worth building only if the warm one-line edit of
`imperium-core` reaches its first test result in under 3 minutes and in at most half the
fresh-worktree time, and the warm full check is at least 4 minutes shorter than the fresh one. Two
checkouts only at 1.6 times the throughput of one or better, with equal verdicts; the sccache
base-directory rival wins within 20 percent. The `imperium-cli` rows are reported and decide
nothing. For the mode of candidate builds, compare the five no-op checks (fixed seconds) and the
five one-line edits (marginal seconds) with incremental compilation on and off.

A local two-tier verdict service for a head (CI-VERDICT) is **not started**. Its condition is
receipt runs filling half the available hours (13 a day) or at least 5 red runs a week that a local
Windows compile or test would have shown, and this timing passing its go rule. So far: one App
receipt run exists (27.8 minutes); 18 red train runs of 22 to 28 December had a failing Rust check
that a Windows computer could have shown (an upper bound from
[the red train runs](ci/red-trains.md), not the baseline count, which has not been made); and
nothing has been timed.

### A red release train

A train run is a CI run of a push to `train/**` or of a pull request from `release/*`.
`node scripts/ci/red-runs.mjs --since <day> --until <day>` reads them through `gh` and gives each
failed run one class, the first of these that one of its jobs has:

- **candidate**: the code or the tests failed.
- **flake**: the same job passed on the same commit.
- **infrastructure**: the hosted runner or a download failed, or only setup steps did.
- **timed-out or cancelled leg**: a job ran into its time limit.

A run cancelled with no failed or timed-out job was superseded and is not a failed run.

1. Read every failed job of the run before pushing again: a push cancels the long jobs still
   running and hides what they would have said.
2. **Infrastructure, time limit or a registered flake** ([flake register](flakes.md)): rerun that
   job, once. `gh run view <id> --json jobs` gives each job's `databaseId`;
   `gh run rerun --job <databaseId>` reruns it and the jobs that need it, one such job after another.
   `gh run rerun <id> --failed` reruns every failed job of the run, so use it only when every one of
   them qualifies. Never rerun a leg that has not passed on a train or release run in the last 7
   days: it costs its whole time again. A second failure is a fault to find. A candidate job that
   passes on a rerun is not cleared: explain its failure or register it before the merge.
3. **Candidate**: take each failing test by name. It belongs to the nodes of the train whose diff
   reaches the test; for a test that always runs because it scans the tree, to the nodes that
   changed what it scans. That node's writer fixes forward on the train. Split the train only when
   the owner of a failure stays unclear.
4. macOS legs do not block a merge or release.

Applied to run 51989472086 (`train/20261227-cargo-group`, 26 December): the test
`every_spawn_site_is_in_a_unit_or_listed_with_its_reason` failed in `rust` and `limits`. It scans
the tree for started processes and named `crates/imperium-local/src/process.rs` and
`process/server.rs`. The train's members that changed those files are the commits of
`fix/839-device-loss` (#861), brought in by the merge of `release/0.2.549`, so that node's writer
fixes forward; the dependency bump the branch is named for does not touch them. No split.

The runs of 1 to 28 December, classified: [docs/ci/red-trains.md](ci/red-trains.md).

**A local pre-flight before a train push: undecided.** The question was whether running
`scripts/check-rust.sh` on the merged head before each train push would save red trains. The rule,
fixed before counting, was to drop it if fewer than a third of the red train runs had every failing
check reproducible on the maintainer's Windows computer. `red-runs.mjs` answers yes, no or unknown
for each failing check: no needs a reason (macOS, infrastructure, a time limit, a job tied to Linux,
or a Windows leg of the same job that passed), and a failure nobody parsed is unknown. Of the failed
runs of 1 to 28 December:

| Runs counted | Every check yes | Upper bound (unknown counted as yes) |
| --- | --- | --- |
| all 48 | 13 (27%) | 14 (29%) |
| 41 with macOS legs left out | 16 (39%) | 19 (46%) |
| the same, `web-e2e` not counted as yes | 8 (20%) | 19 (46%) |

By the rule as written (every failing check of the red train runs) the share is under a third, upper
bound included. Leaving macOS legs out, because they block no merge or release, is a reading of the
rule made after counting and is for the owner to confirm. On that reading the share lies between 20%
and 46%, on both sides of the threshold, so the figures decide nothing. `web-e2e` is assumed to fail
the same way on Windows (Playwright against a fake daemon) and was not run there, and every Windows
leg is taken to reproduce, although some failures depend on the hosted runner (short `RUNNER~1`
paths, administrator rights); running the listed `web-e2e` failures on Windows would narrow the
range. The rule also counts every check, whereas `check-rust.sh` alone covers the `rust` and `lint`
legs: only 3 of the 41 runs (7%) failed in nothing else. 59 of 100 failing tests failed on the
Windows leg. No pre-flight receipts, register of failures of that computer or bisecting tool has
been built.

### A fault of the base branch

One bad commit (or a new toolchain release) on the base turns every branch red with the same
diagnostic. `node scripts/ci/base-faults.mjs --since <day> --until <day>` reads the failed CI runs
of that window through `gh` and keys each failure by check, diagnostic code or test id, path and
normalised span text, never by the base tree. A key seen on two or more unrelated branches (not
stacked on each other; release, train and base branches do not count) is a base fault; a clippy
lint counts as one fault across its places. It only reports.

For a base fault:

1. Start no fix round on a branch for it.
2. Fix it once, in its own pull request into the base.
3. Merge it as soon as it is green, ahead of other work: no branch can take the fix before that.
   Then `git fetch origin` and run the script again with `--fix <merge commit>` to list the open
   branches that lack the fix. A commit the clone lacks is fetched; if that fails the script stops
   and names it.
4. Each branch's own writer updates that branch (merge or rebase of the base) before its next push.
   No second writer commits into a branch an agent is editing.

Replay on 23 to 27 December (`--since 2026-12-23 --until 2026-12-27 --fix
61b8bc63b50d87da74f736c63ea039f5f4e87a1f --fix-green 2026-12-26T03:17:21Z --fix-merged
2026-12-26T17:43:48Z`): `unnecessary_lazy_evaluations` is one fault on 18 branches (the fix's own
branch included), with 39 red runs, 28 of them started after the fix was first green on its pull
request. **As the incident happened the procedure would have avoided none**: the fix was merged into
`release/0.2.549` at 17:43 UTC, after the last of those runs. Had it been merged the moment it was
green, up to 27 of the 28 could have been avoided (the other is a run of `experimental` itself, which
no branch update reaches), and only if every writer had updated before its next push. Hence step 3:
merge the fix at once.

### Post-merge checks and where a failure shows

After a release train merges, nothing is tested again; these runs say which job failed:

- **No CI runs on a push** to `experimental` or `main`, so anything published went through a release pull request.
- **Experimental** (`experimental.yml`) starts on the push. `ci-os-status.sh` finds the proof for each OS: exactly
  one merged pull request of this repository, `release/*` into `experimental`, that made this commit; the commit's
  tree equal to the pull request's final head; and the latest `pull_request` run of `ci.yml` on that head, waited
  for (150 minutes at most) when it was merged early. A direct push, a fork, another branch, a different tree or no
  run publishes nothing and fails the Experimental run with one error saying why and what to do.
  An OS passes only with a successful job of its own and every job of the run successful (a skipped suite is not
  passed), so a release pull request into `experimental` or into `main` runs every suite, whatever it changed.
  After an early merge with a red job, repeat that job in the train's CI run; once green, start `experimental.yml`
  by hand on `experimental` and it publishes that commit. Only the OSes that passed are built and
  published. Its `marker-<os>` jobs move the per-OS tags on the same proof and names the failed jobs
  (`scripts/ci/failed-jobs.sh`). The `Experimental result` job (`scripts/ci/experimental-report.sh`) shows CI,
  build and publish per OS and **fails the run when a build or publish failed or was cancelled**. Each OS has its own verdict, build, publish and marker jobs, so it goes out as soon as its own and the
  shared jobs are decided. No workflow-wide concurrency group exists: publishing and markers are serialised per OS
  (a newer waiting one replaces an older). With
  three publications overlapping, GitHub may drop a waiting one; the next merge or a start by hand makes up for it.
  A draft's age appears to follow the commit date, so an older draft can be deleted at once; a repeated run creates it
  again. A commit that
  changed Markdown under `docs/` only builds nothing (`experimental-prepare.sh`).
- **Stable releases** (`release.yml`) require the same proof for the tagged commit, on every OS: the merged pull
  request from `experimental` into `main`, with an equal tree and its CI run passed. Pre-release tags (`v*-rc`, `v*-beta`)
  carry no proof: nothing checks their commit.
- **Nightly** (above).

The bundle check, the macOS CLI PATH check and the Kani proofs have no `paths:` filter, because GitHub reads a
limited number of changed files and a release train has more: `scripts/ci/paths-changed.sh` decides in their
`changes` job, and a train's own pull request runs them all.

The bundle check (`bundle-check.yml`) builds Linux and Windows x64 for `experimental`, and adds
arm64 for `main` and manual runs. The macOS switch restores the Apple silicon check for
`experimental` and universal check for `main`. A manual macOS-only check skips while paused.

### Stability markers (`marker-<os>` jobs)

After a push to `experimental` (never a fork, always a GitHub-hosted runner), the `marker-<os>` jobs of
`experimental.yml` takes the publication's verdict for each OS (it waits for nothing of its own) and hands the passed ones to
`scripts/ci/stable-markers.sh` (`PASSED`). For each it moves the lightweight tag
`experimental-stable-<os>` to the commit (a forced `PATCH` of `git/refs/tags/...`, a `POST` when the
tag is missing), and only forward: the commit a marker holds must be an ancestor of the new one (the compare API says `ahead` or `identical`), so rerunning an old run cannot move it back. An OS that failed or did not run keeps its tag on the last commit that passed, and
nothing moves while a shared job of that CI run failed. The run summary has a table per platform: passed,
failed, not run or not finished, with the commit each tag points at. Only this job holds
`contents: write`; it is `continue-on-error`, so a tag ruleset that refuses the move shows as an error
annotation and does not redden the run (this repository has no ruleset). **A client that tracks
`experimental` should follow the tag of its own OS**, not the branch tip: the tip may be red on
another platform. The updater does not read the markers yet (a later node).

| Job         | Runs when            | Does                                                          |
| ----------- | -------------------- | ------------------------------------------------------------- |
| `docs`      | Always               | markdownlint, relative-link check, and a report of lines of code (below) |
| `workflows` | Always               | actionlint; the publish scripts' tests (`test-experimental-{publish,prepare,report}.sh`) on merge groups, nightly runs and pull requests that change `scripts/ci/` or `.github/workflows/` |
| `lint`      | Pull requests, `Cargo.toml` exists | Fast-fail stage: `check-rust.sh lint` (fmt and clippy `-D warnings`) on Linux, before the long test legs, which wait for it; also runs on drafts |
| `clippy`    | `Cargo.toml` exists | Format and clippy (`-D warnings`) on the OS legs `lint` does not cover: Windows and macOS, plus Linux on a release or main run, where `lint` does nothing |
| `snapshots` | `Cargo.toml` exists | `check-rust.sh snapshots` on Linux: the checked-in exports (protocol types, tool schemas, method names, command-line help) against what the tests write, beside the tests so it reports early. It gates on every pull request that runs the tests |
| `rust`      | `Cargo.toml` exists  | Tests on Linux and Windows, with macOS by owner opt-in. For `experimental`, Windows runs for relevant paths and security reviews |
| `deny`      | `Cargo.toml` exists  | `cargo deny check` (advisories, licences, sources; `deny.toml`) and the Monty pin check (`scripts/ci/check-monty-pin.sh`), then `cargo machete` (unused dependencies; pinned version, download hash checked) |
| `script-worker` | `Cargo.toml` exists | The script worker and its driver: clippy and tests on Linux x86-64, Linux aarch64, macOS and Windows (on Windows through the daemon's confined launch: the probe runs in the worker's AppContainer and checks that it cannot read a user-only file, a labelled file, the CI runner's own test Credential Manager entry or a loopback port, cannot start a second process or break away from its job, and holds no handle it was not given; the labels cover new and renamed files, and a file moved in keeps its old descriptor, so a user-only file moved in stays closed and one moved from a folder open to containers is logged as the residual), then a release build that logs cold start, binary size and resident memory (`MEASURE` lines in the step summary) |
| `limits` | `Cargo.toml` exists | The resource-cap probes (`imperium-limits`) on Linux, Windows and macOS, Linux inside a delegated cgroup v2 subtree that `sudo` creates with a hard ceiling of its own (`scripts/ci/limits-cgroup.sh`); then, on Linux, the peak tasks and processes of a workspace build and a headless Chromium session (`scripts/ci/limits-measure.sh`). `MEASURE` lines go to the step summary |
| `confine (ubuntu-24.04)` | `Cargo.toml` exists | The CAS confinement profile's tests (`imperium-tools --test confine`) on Ubuntu 24.04, where AppArmor may restrict unprivileged user namespaces: the profile must either work or report `Unavailable` with a reason, never run unconfined. The `rust` job runs the same tests with `IMPERIUM_REQUIRE_CONFINE=1` on Ubuntu 22.04, macOS and Windows |
| `server`    | `deploy/server/` or what it packages changes | Builds the server image and checks it (below) |
| `web-e2e`   | As `web` | The end-to-end journeys (`scripts/check-web.sh e2e`) in Chromium and WebKit, in four parts (`--shard`); informational on a pull request into `experimental` |
| `web`       | `package.json` exists; on a pull request only when `apps/desktop/`, `packages/`, `package.json`, `pnpm-lock.yaml`, `pnpm-workspace.yaml`, `scripts/check-web.sh`, `scripts/ci/detect.sh` or `ci.yml` change | pnpm install (frozen), lint (ESLint from the root, `eslint.config.mjs`: `prefer-const`, `no-var`, `no-param-reassign`, `array-callback-return` and no module-level `let`), typecheck, test, build (`SKIP_E2E=1`; the end-to-end checks are `web-e2e`) |
| `python`    | `sidecars/media/pyproject.toml` exists | uv sync (locked; the media sidecar, no PyTorch in the default group), ruff, pytest over its stdio protocol with the `fake` pipelines (`scripts/check-python.sh media`) |
| `python-cas` | `sidecars/cas/pyproject.toml` exists; on a pull request only when `sidecars/cas/`, `sidecars/cas.lock.json`, `scripts/sync-cas.mjs` (and its test), `scripts/check-python.sh`, `scripts/limited.sh`, `scripts/ci/detect.sh` or `ci.yml` change | `sidecars/cas/` is a pinned copy from [Imperium-Tools](https://github.com/Densetsu152637/Imperium-Tools) with no tests of its own: the pin check (`node scripts/sync-cas.mjs --check`), uv sync (locked, no build, no dev group) and one `python -I -B -m imperium_cas run` calculation with a worker process, on Linux, Windows, macOS |

The `docs` job also reports lines of code: `node scripts/ci/loc-report.mjs` counts the tracked Rust
and Markdown files per crate (src, inline tests, tests, doc comments, Markdown) and appends the table
to the job summary. All counts are physical lines. "src + doc comments" is the non-test source figure;
"all Rust" is every `.rs` line.

The `server` job also starts the compose stack with the TLS override and
`deploy/server/docker-compose.ci.yml`, waits until the daemon is healthy and removes it. Before the
build it runs `check-compose.py` on those merged files, which fails on a port published beyond
loopback or an isolation tier other than `os`. The stack is started by `scripts/ci/smoke-server.sh`,
which also pings the server over SSH and completes a headless run against a stand-in model.

### Server image

`release.yml` and `experimental.yml` call `image.yml` after the release has its Linux bundles. Each
architecture builds the image from the release archive, runs the smoke test and only then pushes by
digest, with a provenance attestation. A last job makes the index, signs it keyless with cosign,
verifies the signature and both attestations, tags it and attaches a digest-pinned
`docker-compose.yml` to the release. Tags of `ghcr.io/densetsu152637/imperium-server`: `X.Y.Z` and
`latest` (stable), `X.Y.Z-beta.N` (pre-release, never `latest`), `X.Y.<run>-experimental` and
`experimental`. `latest` and `experimental` never move to an older version. A `staging-<version>`
tag holds an index until it is verified; do not run it. To check an image by hand:

```sh
cosign verify ghcr.io/densetsu152637/imperium-server:<version> \
  --certificate-identity-regexp '^https://github.com/Densetsu152637/Imperium-App/\.github/workflows/image\.yml@' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

The `web-e2e` job's end-to-end checks (`pnpm --filter @imperium/desktop e2e`, run by `scripts/check-web.sh e2e`;
the `web` job sets `SKIP_E2E=1`) serve the Vite build and drive the interface in Chromium and WebKit against a
fake daemon (`apps/desktop/e2e/fake-daemon.ts`: a WebSocket JSON-RPC server with the handshake,
the methods the app calls at start, and scriptable `files.*` and terminal fixtures). A script run
in the page stands in for Tauri's native side (`invoke`, events and `Channel`), so the harness
replaces the IPC and checks no access rule: who may call a native command is tested on the native
side. The fake's own checks run with the unit tests (`node --test`), and a `test.fail()` positive
control asserts something the page does not show, so a harness that passes everything is noticed.
The Playwright browsers are cached by Playwright's version.

The end-to-end checks also run the UI touch-up's user journeys (J1 to J16 and J19 in
`apps/desktop/e2e/journeys.spec.ts`; J18 under forced colours, Chromium only), an axe accessibility
pass after each journey (`e2e/a11y.ts`; serious or critical violations fail unless listed as known
with the stage that fixes them) and the reduced-transparency check (`e2e/transparency.spec.ts`).
Each journey's end state is captured in the theme and size matrix and uploaded as the `e2e-matrix-<part>`
artefacts (`e2e-traces-<part>` excludes it). See `apps/desktop/e2e/README.md`.

On Linux the `rust` job's tests also exercise how the daemon identifies the desktop app for plugin
approvals ([06](06-extensibility.md#plugin-marketplaces)): pidfds from the socket (`SO_PEERPIDFD`,
kernel 6.5 or later; the runner's kernel is newer) and the namespace check, whose test makes a
`sleep` in another mount and pid namespace with `unshare`, unprivileged where user namespaces are
allowed, else through the runner's passwordless `sudo`. Where neither works that test fails on CI
(the `CI` variable is set) and prints a `skipped:` line elsewhere. On Windows they exercise the
held process handle (an exited peer, a process created after the accept, the image path) and
U7: a test build without the compile-time `IMPERIUM_SIGNED_BUILD` constant counts nothing, and
a child test run with that variable set, a file of that name beside the binary and
`ProgramFiles` pointed at its folder counts nothing either. No workflow sets the constant yet:
it belongs to the Windows Authenticode signing step, which does not exist.
On macOS they connect a `python3` child over a Unix socket and check its audit token: the code
path, `WEBVIEW2_*` and `DYLD_*` variables in its environment, an exited peer, and a peer started under
`sandbox-exec`; a missing `python3` or `sandbox-exec` fails on CI and skips elsewhere.

The presence check's unit tests run in the same job: an injected provider's answers (passed is
`counted`, unavailable `dialog-only`, refused nothing), a presence field a client adds to
`plugins.approve` being dropped, polkit's answers mapped, and on Linux a real polkit query for an
action that is not installed, which must be unavailable. On macOS and Windows the real provider
runs only on CI (the `CI` variable), since elsewhere it would prompt whoever runs the tests.

**Resource caps.** The `limits` job runs `imperium-limits`' tests on the three systems (on Linux
in a delegated cgroup that `sudo` creates) and then the ignored `spawn_time` test, which prints
`MEASURE spawn_time` lines for a process and a hook with and without a unit and sets no bound.
The `limits-dbus` job runs the daemon's cgroup
setup against a real systemd user manager (`scripts/ci/limits-dbus.sh`): from a root-owned cgroup, from a
`systemd-run --scope` and with `busctl` failing or slow. It first asks that daemon, built with default
features, for the machine pool (`scripts/ci/default-build-pool.py`): every `pool.*` call must answer
"not available in this build", and no pool listener or folder may appear. The check scripts run their tests in a
cap unit (`scripts/limited.sh`; see [resource caps](05-tools-and-isolation.md#resource-caps-implemented-in-part)).

### Presence end-to-end (`presence-e2e.yml`)

After the pane scenarios the Linux job installs pinned language servers and runs `editor-lint`
([Language servers](language-servers.md#tested-end-to-end)).

`ci.yml` calls it as its `presence-e2e` job when the change touches any of: in `imperium-core`,
`app_identity/`, `plugin_records.rs`, `rpc/config.rs`, `server.rs` and `plugin_install.rs`;
`imperium-extensions`' `plugins.rs` and `plugins/`; `imperium-ipc`; the app's `plugin_approval.rs`, `main.rs`,
`capabilities/`, `tauri.conf.json` and `linux/` (the polkit action); the editor's files, `imperium-lsp` and
`imperium-core`'s `lang/` and `rpc/lang.rs`; `scripts/ci/presence-e2e/`,
`scripts/ci/detect.sh` and `scripts/ci/install-linux-deps.sh`; `presence-e2e.yml` and `ci.yml`; and
`Cargo.lock`. `scripts/ci/detect.sh` compares the change with its base (the pull request's base,
the merge group's base or the pushed-over commit) without rename detection, so moving a watched
file lists its old path and still runs the test, and it runs the test when the base cannot be
read. `scripts/ci/test-detect.sh`, run by the `detect` job first, checks that on a scratch
repository: a rename of a watched file, an edit of one and an unknown base run it; an unrelated
edit does not. The `CI gate` job needs it, so it **gates merges** whenever it runs;
otherwise it is skipped and the gate passes. It can also be run by hand. It runs only then because
its Linux job builds the release daemon, CLI and desktop app.

- **Linux** (`ubuntu-24.04`): `scripts/ci/presence-e2e/build.sh` builds the three release
  binaries into `target/release` (release, since only a release daemon records `counted` and
  `dialog-only`; a debug one records `dev`), and `run.sh` sets up what a desktop has: Xvfb, a
  session bus with the accessibility bus, polkitd with the action file installed, and a throwaway
  password for the runner's user. `drive.py` then starts the daemon on a scratch home, adds a
  folder marketplace, and drives the app through `tauri-driver` (WebKit's WebDriver), calling the
  app's own `plugin_approve` from its main window. It answers the native dialog by pressing its
  buttons through AT-SPI, reads the dialog's text, and answers polkit through `pkttyagent`
  registered for the daemon's process, in a terminal of its own. Scenarios: approve with polkit
  passing (`counted`; the dialog names the plugin and shows the hook and hash, and polkit's
  prompt is the action's message); *Cancel* on page 2 of a
  plugin with 91 hooks (pages titled "page i of n", nothing installed); polkit refusing a wrong
  password (installed, withheld, nothing recorded); no authentication agent (`dialog-only`); the
  action file removed while an agent runs (`dialog-only`, polkit never asked); and the app started
  with `LD_PRELOAD` (refused with its name, no dialog, nothing sent); and the **Plugins window's
  trust UI**, driven in the same app session through WebDriver (clicks and reads of the page's own
  elements): open the window, the plugin's detail and trust view (the hook and the hash listed),
  *Approve and install* (the native dialog, polkit, `counted`), off and on for the environment (the
  user's view unchanged) and for the user, an update from the marketplace shown in the trust view and
  taken with *Update without approving* (withheld, not approved), *Approve* from the row (`counted`
  again), uninstall and *Undo*. Each one checks the command's answer or the page, and `imperium
  plugin list`. The logs (daemon, CLI, agents, tauri-driver) are
  kept as the `presence-e2e-logs` artifact. With `live` the job runs the
  [live scenario](#live-official-marketplace-presence-liveyml) alone.
  `panes.py` then runs on the same display with a home of its own. Under WebDriver, the Terminal
  panel must say that terminals are off (WebKit's driver sets `WEBKIT_INSPECTOR_SERVER`, which the
  relay refuses), a file opens in the Files panel at a line, the folder tree lists, and a file a
  reply names opens at its line and one outside the session's folders does not. `normal_start.py`
  then starts the app without a driver, reads its window through the accessibility bus and gives it
  real clicks and keys: a terminal opened through the real relay answers a typed command, and a mod
  frame and a Preview page each try `terminal_open` through Tauri's bridge and by a direct request
  to its IPC address. None may be accepted, and the daemon must run no second terminal. The frame
  and the page try `files_write` the same three ways, with the daemon's own token, and no file may
  appear. Under WebDriver the save relay must refuse too.
  `editor.py` then starts the app without a driver once more: real keys type into a file in the
  Files panel and save it, the file on disk must hold what was typed, and a `files.write` from a
  process carrying the daemon's spawn mark (`marked_write.py`) must be refused. This runs on Linux
  only: Windows is a gap, because the app gate refuses unsigned builds there, so no CI build could
  save. tauri-driver
  only creates and ends the WebDriver session; the other calls go straight to WebKitWebDriver, and
  a lost one fails the job and says whether the app runs. A failed run on a `train/` branch keeps
  its logs too.
- **macOS and Windows** (`headless`): runs `imperium-ipc`'s presence tests with their output
  shown, so the log records what LocalAuthentication and Windows Hello answer on a runner with
  nobody at it; neither may pass, and Windows must say Hello is unavailable.

### Live official marketplace (`presence-live.yml`)

The scenarios above use a folder marketplace. This one uses the real
`anthropics/claude-plugins-official`, the built-in default. It calls `presence-e2e.yml` with
`live: true`, which runs the Linux job (the macOS and Windows jobs are skipped) with
`E2E_LIVE=1`, so `drive.py` runs its `live()` scenario instead of the folder ones, on a fresh
home:

1. The official marketplace is listed as built in and read from nothing (no download yet).
2. `imperium plugin marketplace refresh` clones it. **U1 check:** the clone's origin is
   `https://github.com/anthropics/claude-plugins-official`, it holds
   `.claude-plugin/marketplace.json` whose `name` is `claude-plugins-official`, the daemon's
   commit is the clone's `HEAD` and its plugin count is the manifest's. The commit is recorded
   (the remote's `HEAD` is logged beside it, since it may move during the run).
3. `imperium plugin browse` lists it; the live source types are counted and logged (what the
   parser leaves out is a follow-up in the [plan](plans/plugin-marketplace.md#stage-11-agents-docs-and-close-out)).
4. The first of `explanatory-output-style` and `learning-output-style` (small plugins that
   live in the marketplace's own repository and run one hook; `E2E_LIVE_PLUGINS` overrides the
   list) that is still offered with a hook is inspected: the output must show the marketplace's
   commit and a content hash.
5. It is installed and approved through the app's native dialog (which must show that hash)
   and polkit, as in the folder scenarios, and `imperium plugin list` must show it on with
   `origin: marketplace; approval: counted` and the marketplace's commit.

The evidence (the marketplace's commit, plugin, content hash, approval kind and the source
type counts) is written to `live-evidence.json` in the `presence-e2e-logs` artifact and to
the job summary.

**First run** (2026-11-24, the pull request that added it, Actions run 45348457592): the
marketplace was at commit `5cec6716767283f4675a05f5f8855b5b49c81783` (the remote's `HEAD` at the
end of the run was the same), 317 plugins; `explanatory-output-style@claude-plugins-official`
(content hash `39ad85b735b90390d00c45390dccf68ad64bfd98a8531366ed46ec03c9041a62`) was inspected,
installed and approved through the native dialog and polkit, and `imperium plugin list` showed it
`origin: marketplace; approval: counted` at that commit. Source types counted: 55 `path`, 159
`url`, 4 `url` with a `path`, 98 `git-subdir`, 1 `command`.

**It does not gate merges.** It needs the network and a repository this one does not control, so
a failure can be the marketplace's (a renamed plugin, a moved repository, GitHub being slow),
not a regression. It is not called by `ci.yml`; it runs on a weekly schedule (Monday 03:17 UTC),
by hand (`workflow_dispatch`), and on a pull request only when the harness or the workflow
itself changes, where it shows as its own check. A scheduled failure is a prompt to look at the
marketplace, not at a pull request.

### GitHub live check (`github-live.yml`)

The GitHub client in `imperium-github` is tested in CI against a fake server
(`imperium-github-fake`), which only proves the client agrees with the fake. This job runs
`crates/imperium-github/tests/live.rs` (`cargo test -p imperium-github --test live -- --ignored`)
against the real API with the workflow's `GITHUB_TOKEN`, to catch GraphQL documents or REST
shapes GitHub does not accept. It asserts, on `Densetsu152637/Imperium-App`:

- `pr_status` on merged pull request #266: state `MERGED`, a 40-hex head SHA, a node id,
  checks that parse, known `mergeable` and `reviewDecision` values, and that the `rateLimit`
  cost and remaining points were parsed.
- `review_threads` on fixture pull request #271, which is closed, never merged, and keeps its
  branch `fixture/review-thread`: one change to a scratch doc with one review comment. The test
  fails (it does not skip) if the pull request has no threads, so do not delete or edit it.
- `repo_merge_settings` equals the repository's real flags, pinned in the test (squash, merge
  commit and rebase on, auto-merge off; update the pin if the repository settings change). A
  token without push access is not sent the flags (the first run found this); the client
  reports that as an error, and the check accepts it as a pass with a note.
- `collaborator_permission` for the owner: write access (the test prints `BRANCH=ok`), or, if the
  workflow token is refused, a 403 carrying GitHub's "Resource not accessible by integration"
  (`BRANCH=403`); any other refusal fails. The branch that ran is in the job summary.
- The mutations `EnableAutoMerge`, `DisableAutoMerge` and `ReplyToThread`, sent with bogus ids
  so nothing changes: each must fail as "could not resolve" or "not accessible", not as a
  parse or validation error.
- `failing_prs` (`Viewer` then `SearchPrs`): the login resolves and the search parses. The
  workflow token (an installation token) has no user `viewer` (GitHub answers with the app, or
  "not accessible"), so there the test accepts that clean refusal and prints `VIEWER=refused`; with the personal token it must
  print `VIEWER=ok`.
- On every error, the token does not appear.

**Optional personal token.** The workflow token cannot read the merge flags or the owner's
permission. If the repository secret `LIVE_READ_PAT` exists, pushes, the weekly run and
`workflow_dispatch` use it instead (never a pull request), and then the owner must be able to
write and the merge flags must be readable and equal the pinned ones. It may be a fine-grained
personal access token limited to this repository with Metadata: read and Pull requests: read;
creating it is the maintainer's choice, nothing in the repository does so.

Permissions are `contents: read` and `pull-requests: read`. It never runs for a pull request
from a fork (the job's `if` checks the head repository) and has no `pull_request_target`
trigger. The job is `continue-on-error: true`, so a failure shows but does not fail the run;
remove that line after it has passed twice. A failure is a prompt to look at GitHub's schema or
the pinned values, not at a pull request.

## Release channels

There are two channels, each with its own branch, workflow, and update feed.

| Channel      | Source                              | Version                      | Release                                                        |
| ------------ | ----------------------------------- | ---------------------------- | -------------------------------------------------------------- |
| Main         | Tag `vX.Y.Z` on `main`              | `X.Y.Z`                      | `vX.Y.Z (main)`, marked latest                                 |
| Main (pre)   | Tag `vX.Y.Z-beta.N` etc.            | `X.Y.Z-beta.N`               | `vX.Y.Z-beta.N (main)` pre-release; not offered by the updater |
| Experimental | Each push to the `experimental` branch | `X.Y.<run>-experimental` | `vX.Y.<run>-experimental` pre-release (for example `v0.2.9-experimental`) |

Each channel keeps one release. After a new release is published,
`scripts/ci/prune-releases.sh` deletes the channel's older releases and their tags: a new
experimental build replaces the last one, a stable main release replaces every other main
release, and a main pre-release replaces only the last pre-release (so the stable release the
main update feed points at stays). Deleting after publishing means the feed never points at
nothing. Runtime-pack releases are never touched. On the experimental channel an older release
also stays while it holds the newest build of some OS (below).

**Experimental: each OS on its own.** `experimental.yml` builds Linux, Windows and macOS as three
separate calls of `build.yml` and publishes each OS as soon as its own bundles are built, without
waiting for the other OSes, once CI has finished the push and passed that OS. It starts when CI
ends, so Linux usually lands 10–18 minutes after that, Windows 20–26, macOS (Apple silicon only,
below) after its single-architecture build.

**macOS experimental builds are paused. Stable downloads require macOS CI evidence.**

**CI per OS.** Each `verdict-<os>` job reads its OS (`scripts/ci/ci-os-status.sh <sha> <os>`,
read-only, `actions: read`), the triggering `CI` run of the push to `experimental`. Manual runs
are available on the `experimental` branch and wait up to 60 minutes for its push CI at the same
commit. The job applies `scripts/ci/ci-os-verdict.sh`, **the canonical per-OS CI rule**:

- A job belongs to the OS its name names (`windows`, `macos`, `ubuntu` or `linux`, as in
  `rust (windows-latest)` or `presence-e2e / presence e2e (linux)`). A job naming no OS (`docs`,
  `web`, `deny`, ...) is shared and counts for every OS. Every `CI gate*` job and
  `stable-markers` are left out: they aggregate other jobs rather than check anything.
- A job is fine when it finished as success, skipped or neutral (skips come from CI's own change
  detection, so an OS whose legs were all skipped passes). An OS fails as soon as one of its jobs
  or a shared job finished any other way (failure, cancelled, timed out, ...).
- An OS passes when all those jobs finished fine and no more can appear: when the run has
  finished, or when every job of `ci.yml` (`scripts/ci/ci-expected-jobs.sh` lists them) has been
  created, since each needs only `detect`. A slow macOS leg therefore holds back neither Windows
  nor Linux. A finished run with no job for an OS fails it, and an OS still undecided after the wait
  (150 minutes) counts as failed. The early
  pass relies on every job of `ci.yml`, and of the workflows it calls (`presence-e2e.yml`), needing only
  `detect`, or `detect` and `lint` (which needs only `detect`), or nothing, which
  `test-experimental-publish.sh` checks; a job list that is empty or lacks `detect` allows no
  early pass, and the OS waits for the whole run.

An OS that did not pass is not published for that version (the run summary says why), and its
installs stay on their last good build. The stability markers (`experimental-stable-<os>`, the
`marker-<os>` jobs of `experimental.yml`) use the same verdicts, so a marker and a publish never disagree.

**Creating and joining the release.** The OSes of one version can publish at the same time, and
a job can be rerun. The job that creates the version's tag (an atomic API call, so exactly one
does) creates the release: it makes a draft marked as its OS's, uploads its files into it and
publishes it, so installs never see a half-uploaded release. Every other job waits for the
published release and uploads into it. Recovery is idempotent
(`scripts/ci/publish-experimental.sh`):

- If another release of the tag was published first (a takeover, below), the creator deletes its
  draft and uploads into that release instead of failing.
- A rerun that finds its own OS's draft (its earlier attempt stopped) uploads into it and
  publishes it.
- A tag with no release and no draft for about three minutes (the creator stopped at once), or
  with only drafts older than 25 minutes (it stopped while uploading), is taken over: the waiter
  makes its own draft and publishes it. Publishing is first come, first served; a later publisher
  deletes its draft and uploads into the winner. Pruning deletes leftover drafts once they are
  older than the same 25 minutes (a younger one may belong to a job still uploading), and every
  draft of an older version.
- A failed upload fails the job: nothing after it is uploaded, its draft is not published (a rerun
  finishes it) and no feed or checksum part is written, so the feed never names a missing file.

**To verify on the first hosted run** (root watches it): this rests on two GitHub behaviours not
yet observed. First, that publishing a draft (`PATCH draft=false`) is refused while the tag
already has a published release, so one tag never has two. Second, that `gh api` then prints the
error code `already_exists` on stderr, which `xgh_publish` (`scripts/ci/experimental-gh.sh`)
reads. If the second fails, the losing job exits 1 instead of joining; a rerun recovers it by
uploading into the published release. If the first fails, a race could leave two published
releases for the tag. Check the run's release list after the first push that publishes several
OSes at once, or publish two drafts of a scratch tag in a fork.

Each OS uploads its bundles first and only then its two parts, `feed-<os>.json` (its updater
entries) and `SHA256SUMS-<os>`, so no part names a file that is not there yet. It then rebuilds
the release's `latest.json`, `SHA256SUMS` and notes from every part present
(`scripts/ci/experimental-merge.sh`, which also drops a feed entry whose installer is not among
the release's assets), reading them back until they match: whichever OS writes last reads back
and corrects a file written from fewer parts. The notes list the OSes the release holds.

`latest.json` keeps the updater's format, one version with an entry per platform, and lists only
the platforms whose OS has published that version. It cannot point a missing platform at its
previous build: the feed has one version, so that install would be offered its own build again
and again. An install following experimental whose platform is not in the newest release's feed
stays on its build: builds from this change on report it as up to date (the updater's
`TargetNotFound`/`TargetsNotFound`); older builds report a failed check and retry after an hour,
until their OS arrives. On main a missing platform stays an error, since a main release must
carry every platform, and a switch to experimental says the channel has no build for this
platform. Pruning keeps, besides the new release, the newest release that holds each OS's build
(`SHA256SUMS-<os>`; a release from before this split holds every OS), so an OS whose build did
not pass CI keeps its last good build downloadable. It also deletes drafts of an already
published tag or of an older version, and touches only tags of the form `vX.Y.N-experimental`
(or the older `vX.Y.N-experimental.M`) (`scripts/ci/experimental-prune-plan.sh`).

Experimental macOS builds are Apple silicon (`aarch64-apple-darwin`) only, which halves the
slowest build; `release.yml` keeps the universal build for main releases. The experimental feed
therefore has a `darwin-aarch64` entry and no `darwin-x86_64` one: Intel Macs on the experimental
channel stay on their last experimental build (switching them to main gets universal builds).

**macOS experimental builds are paused. Stable downloads require macOS CI evidence.**

Pushes that change only Markdown under `docs/` (CI's documentation fast path) start no
experimental build. `scripts/ci/test-experimental-publish.sh` tests the matrix, the CI verdict,
the job list, the feed merge, pruning and the publisher itself (against a fake GitHub in which
creating a tag and publishing are atomic: three OSes at once, a creator that loses the publish,
an own draft, a stale draft and an orphaned tag) on fixtures (`scripts/ci/fixtures/experimental/`)
in the `prepare` job, before anything publishes. The experimental run itself still runs one at a time (`concurrency:
experimental`), so a later push waits for the earlier run's publishing to finish.

`X.Y.Z` is the version in `apps/desktop/src-tauri/tauri.conf.json`. Experimental builds keep its
`X.Y` and use the experimental workflow's run number as the patch, so every experimental build
is newer than the last. `release.yml` ignores `-experimental` tags.

The version is **0.2.0**, set when the final cleanup was merged;
experimental builds are `0.2.<run>-experimental`. It is declared in the Cargo workspace
(`Cargo.toml`, which every crate and the Tauri shell inherit, and the path dependencies'
versions), `apps/desktop/package.json` and `apps/desktop/src-tauri/tauri.conf.json`, and the
desktop and phone clients send it in their handshake. `PROTOCOL_VERSION` is separate and moves
with the protocol ([02](02-architecture.md)); the mods, `packages/protocol`, `packages/mod-sdk` and `packages/client` keep their own versions.

**Build version.** `imperium --version` and `imperium-core --version` print the release tag and
the short commit, for example `imperium 0.2.281-experimental (223a0d02)`, so an eval run can
record which build it ran on; the daemon reports the same string as its version in the
handshake (Settings → About shows it), as does the CLI's own handshake peer, and headless output records it as `imperium_version`.
`build.yml` sets `IMPERIUM_BUILD_VERSION` (the version without its `v`) and
`IMPERIUM_BUILD_COMMIT` for the build jobs from its `version` and `commit` inputs, which
`experimental.yml` fills from the computed version and the built commit and `release.yml` from
the tag and `github.sha`. `build-support/build_version.rs`, included by the `build.rs` of
`imperium-cli` and `imperium-core`, turns them into the string. A build without them (a local or
pull-request build) is `0.2.0-dev (<commit>)`, the commit from `git rev-parse` or `unknown`
when the sources are not a checkout. `git` runs from the crate's own directory, and the commit
is used only when that directory is inside the repository's top level and the crate's
`Cargo.toml` is tracked, so a source archive unpacked inside another repository prints `unknown`,
not that repository's commit. The script reruns when `HEAD`, the branch's ref or `packed-refs`
changes; it names only paths that exist, because Cargo treats a missing one as always stale (a
`git gc` or `git pack-refs` removes the loose branch ref) and would otherwise rebuild every time.

### `imperium update`

A CLI archive install updates itself with `imperium update`; a deb or rpm install is updated with
the package manager and a desktop install from the app, and the command refuses both.

- `--check` prints the installed and the latest version and changes nothing. Exit status: 0 up to
  date, 10 update available, 1 error.
- **Channels:** `--channel stable|experimental`, else the `update.channel` setting, else the channel
  the installed version names. A lower version is never installed within a channel; moving to the
  other channel's lower version needs `--channel`.
- **Feed:** each release carries `cli.json` (`scripts/ci/cli-manifest.sh`), a platform to archive
  URL and signature. `package-cli.sh` signs the archives with the desktop updater's
  `TAURI_SIGNING_PRIVATE_KEY`, and the download is checked against the public key in
  `tauri.conf.json`. An unsigned or altered download is refused. The signature does not cover the
  version, so every new program must report the manifest's version before anything is replaced.
- **Install:** `imperium`, `imperium-core`, `imperium-script`, `policy/` and `pets/` are swapped
  together or not at all. Running files are renamed aside into `.imperium-previous/`.
- **Daemon:** a running daemon writes its handoff snapshot and stops first. The new one must answer
  the protocol handshake within 60 seconds, or the previous files and daemon come back and the
  command fails.
- **Handoff:** `system.handoff` (the user's own local process only, so not on a server: stop the
  daemon there first) writes `handoff.json` in the data folder, readable by the owner only. It names
  the running sessions, whether each waits for an answer, its model, the daemon's own work, outside
  MCP clients, and the background commands and terminals that will be lost, which the command
  prints. It holds no prompts, command lines, approvals or tokens. The next start loads those
  sessions, tells them what was lost and deletes the file; one older than an hour is ignored.
  Cut-off turns, queued messages and agents come back as after any restart, and an open permission
  request or question is asked again when the resumed turn repeats the call.
- **Rollback:** `imperium update --rollback` goes back to the files the last update replaced.

### Desktop updates

The desktop app updates itself. It checks on a schedule, downloads a newer build in the
background, and installs it when the app quits; the title bar offers **Restart to update** to
install it at once. **Settings → Updates** (also opened by the version button in the title bar)
shows the installed version, when it last checked and when it checks next, and has two buttons:
**Check for updates** (checks now; a newer build downloads and waits for a restart) and **Check
and install** (checks now and, when a newer build exists, downloads it, installs it, and
restarts). It also chooses the channel (main or experimental) and the schedule.
The channel is the `update.channel` setting that `imperium update` reads (main is `stable`), so
changing it in either place changes both; a choice saved by an earlier version is carried over once.
Before an update stops the bundled daemon it asks for the same handoff snapshot as
`imperium update`:

- **Check automatically:** every day (the default), every 7 days, or every 28 days. The interval
  runs from the last *successful* check, whose time is saved (`update.json` in the app's config
  folder), so it holds across restarts: an app opened after the interval has passed checks about
  20 seconds after it starts. A failed check is retried after an hour. Waits are measured against
  the clock in steps of at most 15 minutes, so time the computer spent asleep counts.
- **Check for updates when the computer starts:** registers Imperium to start when the user signs
  in, with `--background-update`. Started that way the app opens no window and does not start
  the daemon: it checks the channel once, installs a newer build if there is one (stopping the
  bundled daemon first, and without starting the new version), and exits. The login entry is
  made with [`tauri-plugin-autostart`](https://crates.io/crates/tauri-plugin-autostart) (2.5,
  for Tauri 2): a per-user `Run` registry value on Windows, a LaunchAgent on macOS, an XDG
  autostart entry on Linux, the same mechanisms `imperium daemon autostart` uses. It is named
  "Imperium update check", so it never replaces the `Imperium` entry that command makes for the
  daemon. Development builds neither register nor check on their own.

Both are app settings, kept in the interface's `settings` document (`updateIntervalDays`,
`checkUpdatesAtLogin`); the interface passes changes to the native side
(`update_set_schedule`), and the app reads the document again at every start, before any
window opens, and adds or removes the login entry to match.

**Channels and switching.** A build belongs to the channel its version names (a `-experimental`
suffix means experimental, anything else main), so the installed build's channel is known after
a restart without being stored; the chosen channel (`channel` in `update.json`) defaults to it.
Within its own channel the updater never downgrades: only a higher version is offered. After the
user picks the other channel, the next check targets that channel's newest release even when its
version number is lower than the installed one (a main build `0.2.0` is lower than
`0.2.163-experimental`), in both directions. That build is offered, not downloaded: Settings →
Updates says it will install the *channel* build *version* (and that it is an older version
number when it is) and asks for confirmation (`update_switch_install`). Nothing is installed on
quit or by a login check while a switch waits. Once the switch is installed the running build
carries the new channel's version, the chosen and installed channels match again, and the
no-downgrade rule resumes. When the chosen channel has no release (or its release has no
`latest.json`) the status says so. When an install follows experimental and the newest release's feed has
no entry for its platform (that OS has not published the version yet, or an Intel Mac; see
"Experimental: each OS on its own"), the app stays on its build and reports it as up to date. A
switch to experimental reports that the channel has no build for this platform, and a main feed
without the platform stays a failed check. The signature check and the feed handling are the same for a
switch.

Each release carries `latest.json`, written by `scripts/ci/updater-manifest.sh` from the signed
installers: the AppImage on Linux, the NSIS installer on Windows, and the `.app.tar.gz` on
macOS (deb, rpm, and MSI installs do not self-update). The app finds its channel's newest
release through the GitHub releases API and checks the installer's signature against the
public key in `tauri.conf.json`. The matching private key is the `TAURI_SIGNING_PRIVATE_KEY`
secret; a build without it publishes no `latest.json`, and installs simply see no update.
Losing the key means installed apps can no longer update, so keep a copy outside GitHub.

## Platform bundles

| Target            | Runner             | Desktop bundles                | CLI archive                            |
| ----------------- | ------------------ | ------------------------------ | -------------------------------------- |
| Linux x86_64      | `ubuntu-22.04`     | AppImage, deb, rpm             | `imperium-linux-x64.tar.gz`            |
| Linux aarch64     | `ubuntu-22.04-arm` | AppImage, deb, rpm             | `imperium-linux-arm64.tar.gz`          |
| Windows x86_64    | `windows-latest`   | MSI, NSIS (`.exe`)             | `imperium-windows-x64.tar.gz`          |
| Windows arm64     | `windows-11-arm`   | NSIS                           | `imperium-windows-arm64.tar.gz`        |
| macOS universal   | `macos-latest`     | `.app`, DMG                    | `imperium-macos-universal.tar.gz`      |
| macOS arm64 (experimental only) | `macos-latest` | `.app`, DMG              | `imperium-macos-arm64.tar.gz`          |

- Each desktop bundle is a complete install: `build-desktop.sh` builds `imperium-core`, the
  `imperium` CLI and code mode's script worker `imperium-script` (which the daemon finds beside
  itself; [05](05-tools-and-isolation.md#programs-run_script-the-interpreter-worker-implemented-in-part))
  for the target and ships them beside the app (Tauri `externalBin`; the app's
  own executable is `imperium-desktop` so the CLI's name stays free), with the bundled
  `policy/` workflow pack and `pets/` as resources. When no daemon answers, the app starts the
  bundled one in the background with `IMPERIUM_RESOURCE_DIR` pointing at those resources and
  its log in the app's log folder; it keeps running after the window closes. Before an update
  installs, the app stops that daemon (only if it is the bundled one), and the Windows
  installer's hooks (`src-tauri/windows/hooks.nsh`) stop it before replacing or removing files.
  An update over an existing install also replaces the bundled `mods`, `pets` and `policy` folders
  whole and removes the pre-rename `imperiumd.exe`, so nothing an older version shipped lingers;
  the user's settings and data are left alone.
  Every shipped binary is replaced, including one a running process holds open: an MCP client
  that started `imperium mcp-serve` from the install folder keeps the old `imperium.exe` open, so
  over an existing install the hooks first rename all three sidecars aside (`<name>.exe.stale`, or
  `.stale1` and so on) and the installer then writes the new ones. If any cannot be renamed the
  ones already moved are put back and the install aborts with a message, so the app is never left
  without its daemon. Stale copies are deleted once the files are freed, at the next install, at
  uninstall or on reboot. After the copy the hooks verify that each sidecar exists; the check is
  existence-based (the old file was moved aside before the copy, so a file there is the new
  build, not a version comparison) and warns when a running process still holds an old copy.
  **MCP clients must reconnect (restart their `imperium mcp-serve`) after an update** to get the
  new tool set.
  `scripts/ci/check-nsis-hooks.sh` (tested by `test-check-nsis-hooks.sh` in CI) fails when a
  sidecar in `build-desktop.sh` is missing from the hooks.
  Both Windows installers install for the whole computer, under `Program Files`, so an ordinary user
  cannot change the app or `imperium-core`; installing and each update ask for elevation, and
  declining leaves the installed version working. Settings, sessions, keys and models stay in the
  user's own folders. An earlier per-user `-setup.exe` install is moved by the next `-setup.exe`
  install (`src-tauri/windows/migrate.nsh`): once the new files are in place, the old copy's own
  uninstaller removes its programs, shortcuts, PATH and uninstall entry, without elevated rights
  (unless UAC is off), and login entries are pointed at the new folder. The old folder keeps `data`.
  Only the account the installer runs as is moved: other users' per-user copies, and yours if another
  account's administrator password is used, stay until removed in Settings. The `.msi` installs under
  `Program Files` over such a copy too, but does not remove it.
  The Windows `-setup.exe` installer adds its install folder to your user PATH, so a terminal opened
  after the install finds `imperium`. The `.msi` installer does not. Uninstalling removes that entry.
  A PATH entry you added yourself is left alone. The `.deb` and `.rpm` packages install `imperium` in
  `/usr/bin`. The AppImage and the macOS app do not add it to your PATH. `build.yml` tests this on the
  x64 bundles, in a container (`scripts/ci/test-installer-path.sh`) and on the Windows runner
  (`scripts/ci/test-installer-path.ps1`). The Fedora smoke test leaves out weak dependencies.
  It retries DNF repository and dependency download failures up to twice and reports other
  install failures immediately.
- Linux builds use Ubuntu 22.04 for an older glibc baseline (2.35), and so does the `server` job, which packages
  the same archives. `scripts/ci/check-glibc-baseline.sh` stops `package-cli.sh` in CI before it compiles when
  the builder's glibc is newer. The server image's Debian base, pinned by digest, has a newer one.
- The deb and rpm install polkit's action for plugin approvals' presence check
  (`/usr/share/polkit-1/actions/org.imperium.plugins.approve.policy`, from
  `apps/desktop/src-tauri/linux/`); `scripts/ci/check-linux-packages.sh` fails the Linux bundle job
  if a built package lacks it or carries another copy. The AppImage cannot install it, so its
  approvals are `dialog-only`.
- MSI and RPM reject the hyphen in pre-release versions, so pre-release and experimental builds
  ship NSIS on Windows and AppImage and deb on Linux.
- Every release includes `SHA256SUMS`. An experimental release also has each OS's `SHA256SUMS-<os>`
  and `feed-<os>.json`, from which its `SHA256SUMS` and `latest.json` are built.
- `build.yml` takes `os` (`all`, or a comma-separated list of `linux`, `windows`, `macos`) and
  `macos_target` (`universal` or `arm64`); the defaults, `all` and `universal`, are what
  `release.yml` and `bundle-check.yml` build. `scripts/ci/build-matrix.sh` turns them into the
  matrix. Rust builds are cached per bundle (`Swatinem/rust-cache`, keyed by the bundle id) and
  the pnpm store by `actions/setup-node`.

## Runtime packs

Desktop bundles do not include inference runtimes. The app installs llama.cpp's own release
build for the ref pinned in `runtimes/llama-cpp.env` from
[ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp/releases), verified against the
SHA-256 digests GitHub publishes for each asset
([04](04-models-and-routing.md#runtimes)); raising `LLAMA_CPP_REF` is all a llama.cpp update
needs on the release side, once the new ref's builds are checked locally.

There is no runtime-pack pipeline of our own: an earlier `runtime-packs.yml` never built
Windows CUDA or macOS packs and was removed once the app switched to llama.cpp's own builds.

vLLM is never packaged (see [04](04-models-and-routing.md#runtimes)).

## Mobile

The owner has paused mobile tests indefinitely. Android signing and its manual dry run remain
independent. When enabled, `phone.yml` builds `apps/phone` (Tauri 2 mobile) for every change under the paths it lists, so
other pull requests do not pay for it. Pull requests into `release/<version>` skip these jobs; the
train's own pull request runs them. Pull requests sign nothing:

- `android-build` builds the debug APK for arm64 and x86_64 and uploads it
  (`imperium-phone-debug-apk`).
- `android-smoke` installs it on an API 34 x86_64 emulator and waits for `IMPERIUM_PHONE_READY` in
  logcat, a line the page makes the native side write once it has rendered.
- `ios-sim-build` generates the Xcode project (macOS only, so it is not committed yet) and builds
  the simulator app.
- `ios-sim-smoke` installs it on the newest iPhone simulator and waits for the same line in the
  simulator's unified log (Tauri on iOS sends the app's stderr there).

The Android project is committed under `apps/phone/src-tauri/gen/android`; its manifest turns
backup off and excludes all app data from cloud backup and device transfer
(`apps/phone/test/android-manifest.test.ts`). The store builds (Play, TestFlight) come later.

### Signed Android APK

`release.yml` has a `phone` job that no other job needs. With the four signing secrets
(`apps/phone/signing/README.md`) it builds the release APK (arm64 and x86_64, Android 7.0 / API 24 or
later), checks its certificate against the repository variable `IMPERIUM_ANDROID_CERT_SHA256`,
attaches the APK and its SHA-256 to the release and names the oldest Android in the release notes.
The version name is the release's version and the version code `major * 1000000 + minor * 1000 +
patch`. Without the secrets the job does nothing.

Running `phone.yml` by hand with `dry_run` builds and checks the same APK, looks for the end-to-end
entry point in it, and uploads it as a workflow artifact only; it checks that the list of releases
did not change.

## Secrets

Optional; builds succeed unsigned when they are absent (without the updater key, releases have
no update feed).

| Secret                                                    | Used for                       |
| --------------------------------------------------------- | ------------------------------ |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Updater signatures     |
| `IMPERIUM_ANDROID_KEYSTORE_B64`, `IMPERIUM_ANDROID_KEYSTORE_PASSWORD`, `IMPERIUM_ANDROID_KEY_ALIAS`, `IMPERIUM_ANDROID_KEY_PASSWORD` | Android APK signing |
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY` | macOS code signing |
| `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`             | macOS notarisation             |
| Windows signing (Azure Trusted Signing, to be decided)    | Windows code signing           |

## Repository settings

`main` is protected (applied 2026-11-07):

- Changes land through pull requests; direct pushes are rejected, including for admins.
- The `CI gate` check must pass. Branches need not be up to date with `main` before merging.
- Linear history; no force pushes or deletion; review conversations must be resolved.
- GitHub requires no approving review, because the sole maintainer cannot approve their own
  pull requests. The maintainer's explicit go-ahead is the approval, and the maintainer merges
  or authorises the merge.

`experimental` is the default branch (since 2026-11-08), so pull requests target it; every
merge into it publishes an experimental release. `main` only takes `experimental`: the
`source branch` job (part of `CI gate`) fails any pull request into `main` from another branch.
Promoting is a pull request from `experimental` into `main`, then a `vX.Y.Z` tag on `main` for a
main release. Each step is proved by that pull request's CI run, so keep the branch up to date with its base: a
merge commit whose tree differs from the tested head publishes nothing.

### SearXNG live check (`searxng-live.yml`)

The spike of the managed local search instance. On `ubuntu`, `macos` and `windows`, under
Granian and under waitress, `scripts/searxng-spike.sh` installs the SearXNG commit named in
`runtimes/searxng.env` with uv and the hashed wheels-only `runtimes/searxng/requirements.lock`,
runs `runtimes/searxng/imperium_searxng.py` against a fake engine on `127.0.0.1`, and checks:
`/healthz`, a search through the fake, `/image` 404, a wrong token 401, a wrong `Host` 403, a
loopback-only listener, and `/imperium/suspensions` after the fake answers 429. The job log and
summary record install size and time and start time per cell. It never contacts a real search
engine, is informational, and is replaced by the real workflow when the install lands.

- **The pin is the commit and its archive digest.** GitHub's archive of that commit is what is
  installed, and the install refuses it unless its SHA-256 is `SEARXNG_ARCHIVE_SHA256` (if GitHub
  ever changes how it generates archives, the install fails closed until a pin bump). Changing
  `SEARXNG_COMMIT` needs a change to the lock
  in the same pull request (`scripts/ci/check-searxng-pin.sh`, in the `deny` job, like the Monty
  pin), and the `deny` job (so the merge gate) fails when the lock does not pin every requirement of
  that commit's `requirements.txt`, which it fetches at the pinned commit. The lock is compiled with `--exclude-newer`, so a fresh compile
  reproduces it.
- **Egress check, Linux only.** The Linux cells run the launcher under `strace -f` for `connect`.
  It traces `connect`, `sendto`, `sendmsg` and `sendmmsg`, and the job fails on any
  destination that is non-loopback or on port 53 (which includes lookups through the local
  `127.0.0.53` stub), and when the trace log is missing or empty. macOS and Windows have no egress check.
- **What the egress check found.** With the fake engine only, SearXNG's default
  `tracker_url_remover` plugin still fetches ClearURLs rules from `cdn.jsdelivr.net` when it
  initialises (the first start, then cached on disk), so a second start can hide it. The spike's
  settings therefore set `plugins: {}`, which replaces upstream's default plugin list, and the
  check asserts that no plugin and no engine other than the fake ones is loaded. The generated
  settings of the real install must do the same.
- **Review.** The repository has no `CODEOWNERS` file, so `runtimes/` has no automatic reviewer;
  a change there (a new pin, a new lock) needs the same review as any dependency change.
- **The real install (`install` job).** On the three operating systems it runs the ignored
  `searxng_live` test of `imperium-local`, which calls the daemon's own install code
  (`crates/imperium-local/src/searxng_env.rs` and `searxng_env/`): the pinned uv (always downloaded, never one from `PATH`), the
  digest-checked source, the hashed wheels-only sync under the install environment allowlist, and a
  start under Granian, then waitress when Granian fails, that checks `/healthz` and that `/config`
  lists exactly the chosen engines and no plugin. It sends no query. It is informational until it
  has been stable for two weeks. Its unit tests (fake runner, fetch and start) run in the `rust` job.
- **The pin script.** `scripts/searxng-pin.sh pin <commit>` checks that the commit is an ancestor of
  upstream `master` and has been on it for three days (counted from the merge of its pull request,
  or from the first time the script saw a direct push, kept in `runtimes/searxng/seen.txt`;
  `--security` skips only the wait), then regenerates the archive digest, the lock, the uv digests
  and the engine lists (`engines.txt` and `engines-refused.txt`; `engines-extra.txt` and
  `engines-excluded.txt` are kept by hand), runs `pip-audit`, and writes the review section for the
  pin pull request. The `deny` job runs `scripts/ci/test-searxng-pin.sh` on recorded API answers.
- **Still to remove:** `IMPERIUM_SPIKE_NO_WORKING_DIR` from the launcher (the spike's second Granian
  run uses it), and the `pwd` stub once the pinned commit no longer imports `pwd` at module level.

### Lookup packs (`lookup-packs.yml`)

The pull-request checks build each reference lookup pack (`tools/lookup-packs`) from a tiny
fixture in the real upstream format. This job runs `scripts/ci/lookup-packs-verify.sh --real`:
it downloads every upstream artifact pinned in `packs/lookup.lock` over HTTPS (curl stops a
download larger than the pinned size), refuses one whose size or SHA-256 differs from its pin,
builds each real pack twice, requires the two `pack.db` files to be byte-identical, prints each
pack's size, row count and licence file, and checks that lookups such as `Vec::push` and
`os.path.join` find the expected entries. Each build also writes the licence text taken from the
upstream archive next to `pack.db`, and fails when the archive does not hold it.

It needs the upstream hosts (princeton.edu, static.rust-lang.org, python.org), so it does not
gate merges and its job is `continue-on-error`: it runs weekly, by hand, and on a pull request
from this repository that changes the lock file, `tools/lookup-packs/**`, the script or the
workflow. It never runs on a pull request from a fork, and its token is read-only
(`permissions: contents: read`). A scheduled failure is a prompt to look at an upstream host or
a changed artifact, not at a pull request.
