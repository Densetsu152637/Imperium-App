---
name: github-actions
description: Writing or changing GitHub Actions workflows, plus local rehearsal with act.
---

# GitHub Actions

Role: shared. Lane: core. Load when: writing, changing or diagnosing GitHub Actions workflows, or rehearsing them locally.

This guide owns workflow authoring, hosted check diagnosis, and local rehearsal. [Git publication](../../guides/git-publication.md#pull-requests-and-merge-rules) owns merge gates; [validation](../../guides/validation.md#shared-validation-rules) owns check evidence; [environment configuration](../environment-configuration/SKILL.md#secret-handling) owns secret handling.

## Author workflow files

- Inspect existing workflows, project scripts, required checks, and runner requirements first. Use the same formatter, linter, build, and test commands locally and in CI; keep application logic in project scripts, not YAML.
- Use `pull_request` for PR checks and restrict `push` to the temporary `train/**` branches of a merge train. Tests never run on a push to `main` or another base branch; after a merge only release jobs run ([no tests after a merge](../ci-and-hardware/native-os-ci.md#no-tests-after-merge)). Add `merge_group` when the repository's merge queue requires it. Keep required job names stable.
- Install dependencies from the committed lockfile. Follow repository action-pinning rules; otherwise prefer reviewed full commit SHAs.
- Start with minimal `permissions`, typically `contents: read`; grant more only to jobs that need it. Untrusted PR code must not execute with privileged tokens or deployment secrets. See [GitHub token permissions](https://docs.github.com/en/actions/tutorials/authenticate-with-github_token).

Adapt this skeleton to the consuming project. `scripts/check.sh` represents its existing check script; add its documented toolchain/dependency setup before running. The action tag is illustrative; resolve an approved version or SHA first.

```yaml
name: Checks
on:
  pull_request:
  push:
    branches: ['train/**'] # merge train only; drop `push` without one
permissions:
  contents: read
concurrency:
  group: ${{ github.workflow }}-${{ github.event_name }}-${{ github.event.pull_request.number || github.ref }}
  cancel-in-progress: ${{ github.event_name == 'pull_request' }}
jobs:
  checks:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v6
        with:
          persist-credentials: false
      # Add the project's runtime and locked dependency installation here.
      - name: Project checks
        shell: bash
        run: bash scripts/check.sh
```

Syntax and events: [GitHub workflow reference](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax). Checkout requirements: [actions/checkout](https://github.com/actions/checkout).

## Fast CI checks

Run the project's own build and test scripts through PR CI under [CI-first checks](../../guides/validation.md#ci-first-checks). Workflow syntax and expression errors are caught by [actionlint](https://github.com/rhysd/actionlint) in CI; plain YAML validation does not understand Actions semantics, so do not substitute it.

Locally, run actionlint and [pre-commit](https://pre-commit.com/) hooks only as [quick checks](../ci-and-hardware/SKILL.md#ci-first-checks). Configure the project's `.pre-commit-config.yaml` with its existing pinned versions so CI runs the same fast formatter, lint, whitespace and workflow checks on the PR. Keep expensive integration tests and full container runs out of the default fast hook; CI runs them on the node or train PR.

## Control hosted runtime

- Use positive path filters for optional expensive workflows (source, tests, dependency manifests/lockfiles, build configuration, shared scripts, `.github/workflows/**`). Example fragment, adapted to actual project paths:

  ```yaml
  on:
    pull_request:
      branches: [main]
      paths:
        - 'src/**'
        - 'tests/**'
        - 'scripts/**'
        - 'package.json'
        - 'package-lock.json'
        - '.github/workflows/**'
  ```

  Branch and path filters must both match; PR branch filters target the base branch. A workflow skipped by path/branch filtering can leave required checks Pending and block merging. Keep required workflows triggered for every relevant PR; filter expensive jobs inside them and provide an always-run required gate that reports failures and handles intentional skips. Do not apply this optional fragment to the required-check skeleton above. See [filter semantics and required-check warning](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#onpushpull_requestpull_request_targetpathspaths-ignore).
- Avoid duplicate `push` and `pull_request` runs for the same commit, by restricting `push` to `train/**` and using `pull_request` for everything else; per-stream CI under the [parallel CI](../../guides/validation.md#parallel-ci) exception then needs a PR or `workflow_dispatch`.
- Set strict, realistic job `timeout-minutes` and tighter step timeouts for potentially hanging commands.
- Cache package-manager downloads with a supported setup action or `actions/cache`; custom keys include OS, toolchain version, and lockfile hash; still run the locked install after restoring. Never cache secrets. See [GitHub dependency caching](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching).
- Cancel obsolete PR runs using a group scoped to workflow, event, and PR/ref, as in the skeleton, so independent PRs/workflows cannot cancel one another. Deployment cancellation needs a separate decision. See [GitHub concurrency](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/control-workflow-concurrency).

## Fast CI for parallel PRs

For affected-only PR jobs, fast-fail ordering, sccache and nextest, the `push: train/**` trigger for the [merge train](../../guides/git-publication.md#merge-train) and self-hosted runner safety, load [CI speed](ci-speed.md).

## Diagnose hosted checks

1. Start with the workflow used by the failing or missing run. Record the PR head and base, workflow definition revision, revision actually checked out, and run and attempt. A synthetic event or a previous head can explain a condition but cannot establish a current result.
2. Make one row per job or relevant matrix leg. Record event and action, base or ref, changed-path rule, job condition, `needs`, runner, effective token permissions and trust of the checkout. Mark required check names from the repository protection settings. Apply the actual event and representative near misses to the rows.
3. Distinguish an absent run, a skipped job, a failed dependency and an unavailable runner. Inspect the original job log before changing a condition or retrying. Use [Fast-fail ordering](ci-speed.md#fast-fail-ordering) and check the dependency and gate rows again after a fix. For a change in formatter settings or exclusions during a repair, identify the authorized scope, the exact check and coverage affected, and the evidence for correcting the old expectation. Route weakened coverage to [CI fix review](../review-gates/critic-rounds.md#ci-fix-rounds).
4. Select affected checks from declared hosted jobs and project scripts. In an Expo project, map a native configuration or lockfile change to its configured compatibility target. In a Vue project, map changes affecting single-file component types to its configured Vue-aware typecheck. Capture the job, actual command and checkout revision. If only a generic TypeScript target exists for a Vue change that touches template types, leave template coverage unverified. If there is no hosted Expo compatibility target, report that coverage gap. Use [CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks) for where checks may run.

### Trace a docs-only PR

The [Doctrine Docs workflow](../../.github/workflows/docs.yml) admits `pull_request` actions `opened`, `synchronize`, `reopened` and `edited` with no path filter, and ignores a `release/**` base. A `synchronize` that changes only `guides/validation.md` into `release/0.19.0` therefore starts no run, so no job or `gate` result is expected there. Retargeting that PR to the default branch sends `edited` with the new base, which triggers the workflow. The jobs inherit `contents: read`.

| Jobs | Needs | Runner selection |
| --- | --- | --- |
| `scope`, `docs`, `tools-pin`, `ratio` | None | Ubuntu |
| `xhost` | `scope` | Linux, Windows and macOS |
| `gate` | `scope`, `docs`, `tools-pin`, `xhost`, `ratio` | Ubuntu. Evaluates completed needs even when an upstream job fails or is skipped. |

For the retargeted docs edit, `scope` reads the event and base and sets the full OS list. Only `xhost` consumes it as a matrix. The [gate](../../.github/ci-scope.mjs) reads the job results. If `tools-pin` is missing, it reports `tools-pin: missing` and fails. A `closed` event is outside the declared triggers and provides no run evidence.

### Verify action and workflow pins

Apply the existing [authoring pin policy](#author-workflow-files) to each `uses` entry in scope, including reusable workflows and their called actions. Record the approved ref and its policy or review locator, then compare it with the declared ref and the revision resolved by the run. For example, if the review approved `actions/checkout@0123456789abcdef0123456789abcdef01234567`, a run resolving that commit satisfies the pin. A change to `actions/checkout@v4` needs evidence that the tag is permitted and resolved to the reviewed revision. Keep the affected pin evidence open if the ref changed without approval or its resolution cannot be established. Read the pinned source and run setup information when no corresponding checker exists. The Docs workflow's `tools-pin` job checks the bundled tools copy. Review the workflow action and reusable-workflow refs separately.

### Attribute shell evidence

For an approved read, record the exact command, shell, working directory or run and job, source revision, exit status if available and decisive output locator. Preserve the read's status before piping or summarizing output. In Bash capture the status of the relevant pipeline command immediately. In PowerShell capture `$LASTEXITCODE` immediately for native commands and check cmdlet errors separately.

When validating an existing host evidence control, feed it the supported eligible read and a nearby unrelated read or result that lacks completion. For example, the [large output capture](../../guides/context-output.md) can retain an eligible bare `git show` or `Get-Content` result and labels its exit status unavailable. Verify that the resulting reference resolves to that read. A successful nearby command, an absent reference or a bare response without status cannot prove a check passed. Keep replay findings separate from native host and hosted job observations.

### Review workflow trust

Check effective permissions, checkout provenance, install steps and cache readers and writers in the job rows. Privileged event or identity-token jobs keep caches within their own trust boundary and do not share them with lower-trust jobs. In a new or modified locked install, prefer disabling unnecessary lifecycle scripts when compatible. Document required scripts and use approved project steps in the trusted job.

Exercise any existing workflow policy checker at its own entry point with a read-only PR job and an inert fixture that requests privileged execution of an untrusted checkout or an unapproved lifecycle step. If no corresponding checker runs in the hosted workflow, record that coverage gap and the source-review outcome separately. Send permission or trust-boundary changes through the existing [security review](../security-assessment/SKILL.md#scope-and-threat-model) and publication route.

### Review supplied dependency evidence

1. For an authorized inventory comparison, identify the package manager and checkout revision. Use the supplied manifests, lockfiles and configured tool packages to list exact resolved versions and scopes. Record the advisory snapshot date and source, package and affected range, match evidence and unreadable or missing scopes. A manifest range alone leaves the installed version unknown. For example, a supplied advisory affecting versions before 2.4.0 matches a lock entry at 2.3.9. A separate tool package lacking its lockfile stays unverified even when the app lock is clear.
2. For a supplied incident, correlate affected lock entries with the exact install or publishing runs, artifacts those runs produced, and job identities and cache keys they used. Record confirmed links and gaps. A run for a different revision does not establish that an affected artifact was published.
3. Give the existing owner the affected scope, evidence gaps and containment decisions, including whether an affected identity or cache needs a scoped pause. Record the owner's restoration criteria if containment is authorized. For a cache, check that an approved rebuild through the trusted job produces a clean cache in the same trust boundary before restoring use. Follow the [incident investigation](../debugging/SKILL.md#scope-and-inputs) and [dependency change](../operations/dependency-upgrades.md#dependency-upgrades) guides for follow-up.

## Verify before handoff

Run static checks locally, then verify the changed workflow on hosted runners under [CI-first checks](../../guides/validation.md#ci-first-checks). Root pushes integrated work and an implementer pushes its own draft-PR branch; any other leaf commits and reports the hosted checks as pending CI with the commit SHA. Load [local rehearsal](local-rehearsal.md) and use act for supported jobs only when hosted runs are unavailable. Exercise event-dependent conditions with representative payloads (PR/base branches, missing optional fields). Verify path-filter cases (source, docs-only, lockfile, workflow edits), fork permissions, cache misses/hits, timeouts, and cancellation on GitHub where local execution cannot establish behavior. Report unrun hosted checks explicitly under the linked validation guide.
