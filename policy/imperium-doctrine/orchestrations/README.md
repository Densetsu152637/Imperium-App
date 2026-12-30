# Orchestrations

The [`workflows/`](../workflows) scripts are Claude Code adapters. Host-neutral contracts and golden traces let maintainers check other hosts against the same behaviour. Doctrine CI (`docs.yml`) runs `node scripts/workflow-trace.mjs` and `node --test tests/orchestrations`.

## Layout

```text
orchestrations/
  <name>/
    contract.json        the contract: args and returns (schema subset), phases, roles, tier rules, effects
    fixture.json         canned results by label (agents) and by child workflow name, plus the args under test
    trace.golden.json    the expected trace for every tier the contract lists
```

`<name>` is the script's name: one directory for each entry in `plugin.json` `workflows`. The test `tests/orchestrations/contracts.mjs` fails when the two lists differ.

## Contract

`contract.json` fields:

- `name`, `source` (`workflows/<name>.js`), `description` (one line).
- `tiers`: the intensity tiers checked (a subset of 1, 2, 3).
- `phases` lists `meta.phases` titles in order. The script must enter every listed phase and no others, using `phase('<title>')` or an agent's `phase: '<title>'` option.
- `roles` maps roles to Doctrine profiles (`doctrine:<name>`) and phases. `contractProblems` checks the `agents/<name>.md` file and declared phases. `traceProblems` requires every `agentType` to match a role and each call's phase to belong to that role. Calls need a phase whenever the script declares phases. Child workflows are excluded. The header has no roles to compare.
- `args` and `returns` use the object schema subset below. Tests compare argument names and type families (string, number, boolean, array, object) with the script header. `integer` counts as number and `[string]` requires string items. `required` lists exactly the arguments whose header lacks "optional" or "default". The header's return shape must match all top-level keys, including early returns. Prose does not count.
- `tierRules` describes each tier in one line. Tests compare only header tier-1 agent counts with `maxAgents`, leaving these descriptions unchecked.
- `maxAgents` caps calls per tier. [The contract tests](../tests/orchestrations/contracts.mjs) pin each tier-1 cap by name in `TIER1_CAPS`. Every header count must match. The parser recognises "tier 1 ... N agents" (including caps and upper bounds), "tier 1 default N" (implement-node) and "tier 1: N ... plus one judge" (innovate's N lenses and judge).
- `childBudget` maps each child to its allowance field, e.g. `"implement-node": "agentBudget"`. In pr-backlog-sweep, `tier` selects triage-ci's one-agent tier 1. At capped tiers the check runs each resolved child with its own script and fixture, using the parent's tier and allowance, plus `kind` and `maxRounds` for `fix-round` because conflicts skip classification. Actual child calls count toward the parent's cap alongside direct calls. Tests flag overspending, allowances beyond the remaining budget or child's tier-1 cap, missing entries or fixtures, nonpositive or invalid allowances, stopped runs and grandchildren.
- `effects` describes direct actions. `writes` is `none`, `report` or `worktree`. Only implement-node declares `pushes` and `opensPrs` for its feature branch and draft PR. A PR handoff leaves unresolved work for root to route to the same recorded workers. This also applies when capture-rule or review-fix calls it as a child. Every workflow sets `merges` to `false`.

### The schema subset

Schemas use object (with `properties` and `required`), array (with `items`), string, boolean, number, integer and enum. A `type` may be a union with `null`, for example `["string", "null"]`, where a branch can return null. The script validator refuses other schema keywords and accepts extra object properties. Ratio typed records reject extra properties.

## Fixture

`fixture.json` holds:

- `args`: the arguments under test. The harness adds `tier` for each tier the contract lists.
- `agents` maps script labels such as `critic:<id>:r1` to results. Each result must satisfy the script's schema. An explicit `null` simulates agent failure, passes through unchanged and skips schema validation.
- `workflows` maps child workflow names to results. An explicit `null` simulates an unregistered name, throwing to exercise fallback.

Every tier needs complete fixtures. A missing label returns `null` and fails the check.

- Optional `failures` holds named early returns. Each case sets `tier`, overrides `agents` (`null` for failure), optionally overrides `args` and `workflows`, and pins ordered `labels` and `return` fields in `expect`. Tests enforce `returns` on these cases without golden traces. Every orchestration has a case. Separate cases cover failed reviewers, scouts, classifiers, researchers, lenses, judges and synthesizers.

If a script throws, the check reports the error, reached labels and gaps, then continues with the next orchestration.

## Trust boundary

Doctrine CI runs the PR's copy of `workflows/<name>.js` with a read-only token and `persist-credentials: false`. PRs can already change test code in the job. The docs checker's rule-16 parser rejects non-literal meta, including calls, assignments and variables, before execution. The contract's `source` must be `workflows/<name>.js`.

Recorded exception to the JavaScript guide's `new Function` rule: the harness uses `AsyncFunction` to trace the checked-in script body in process. Runtime and user input stay data. This exception applies only to this harness. Node's `vm` offers no security boundary.

## Golden traces

`trace.golden.json` maps each tier to the events the script made, in order. Each event has these fields, in this order:

| Field | Meaning |
| --- | --- |
| `phase` | the agent's `phase` option, or the current `phase()` title |
| `label` | the agent's `label`, or `workflow:<name>` for a child workflow |
| `profile` | the agent's `agentType` (null for a child workflow) |
| `tier` | the tier of the run |
| `isolation` | the agent's `isolation` option (null when unset) |
| `schema` | a 12-character hash of the agent's schema (null when unset) |
| `promptHash` | a 16-character hash of the rendered prompt (of the input, for a child workflow) |

The prompt hash is what makes the check bite: a changed prompt, label, profile, phase or schema changes the golden and fails the test. The golden is checked, never edited by hand. Regenerate it after a deliberate change, and review the diff before committing:

```text
node scripts/workflow-trace.mjs --write <name>
```

Within a `parallel` or `pipeline` barrier the branches run concurrently. Each branch's own calls keep their order (a verifier before its arbiter), and the branches are listed sorted by content, so the golden does not depend on timing.

Use `workflowReplies[name][input.id]` for per-node reports. A missing id fails the call. Use `workflows` for a fixed reply or `null` if the name is unavailable.

## What the check proves

`node scripts/workflow-trace.mjs` executes each async script body in Node with shims for `agent`, `parallel`, `pipeline`, `phase`, `log`, `workflow`, `args` and `budget`. Top-level `await` and `return` work. For each tier the check verifies:

- the contract and fixture before execution;
- golden events in order and fixtures for every reached agent label and child call;
- successful returns against `returns`;
- each `agentType` and phase against the contract;
- `maxAgents` for direct calls plus calls in resolved children run under their `childBudget` allowances, with each child also within its allowance.

Script errors, missing fixtures, and schema failures remain per-run results and the CLI continues. Canned replies demonstrate dispatch behavior. Live models and repositories require workflow runs and critic review.

## Parity with other hosts

The Ratio adapters must reproduce their JavaScript golden traces and prompt hashes in every tier. See [Trace parity](#trace-parity) for CI coverage.

## Portable runner

Use Node from a trusted checkout or generated Codex or Antigravity package. The runner executes the installed script in process, even for previews. Trust the package, project, profiles, arguments and working directory. Keep credentials away from PR copies.

```sh
node scripts/workflows/run.mjs --backend fake --all
node scripts/workflows/run.mjs innovate --host codex --print-plan
node scripts/workflows/run.mjs innovate --host generic
```

Fake mode selects the packaged host (generic in a checkout), checks goldens, replays contracted workflows with canned agent and child replies at every tier, and reads metadata for uncontracted scripts. Plans show argv with `<private>` for generated paths and start no child processes. Missing replies yield null and can suppress later calls. Keep plans private because argv may contain prompts. Generic mode prints phases and roles for manual execution.

Live CLI integration remains unverified. Pass header-shaped JSON via `--args` and remove `--print-plan` to use host credentials and budget. Codex uses `codex exec` in workspace-write mode. Antigravity uses `agy` and offers `--backend gemini-cli`. Put an executable CLI on PATH. Windows shell wrappers are unsupported. The default tree-wide limit is 100 agent calls. Set a positive `--budget` to override it. Gemini can retry one invalid response per call. Failures set `error` and a nonzero exit. Resume and progress UI are unavailable. Provide required child tools, including Imperium MCP and hardware leases for `shepherd-local`.

Models use `economy`, `specialist`, or `frontier`. Omit the model to use the profile tier, with the host default unless mapped. Point `DOCTRINE_TIERS` to a host-builder JSON override or use `~/.config/doctrine/tiers.json`. For example, `{"economy":{"model":"flash","effort":"low"}}` selects a model and Codex effort. Google backends ignore effort. Workflow intensity (`args.tier`, 1–3) is independent.

Set `DOCTRINE_WORKTREE_ROOT` to absolute storage outside the checkout. Start in the intended project with its remote-tracking base fetched (default `origin/main`). Writer branches live under `Git-Worktrees/<repository>/feat/`. Each numbered migrate writer shares a dedicated tree with its matching validator. Residual and integration reviewers get every partition's paths, tracked diffs, and untracked names. Root must commit and verify pending edits for migration to pass. A clean no-op needs no commit. Other concurrent writers need separate child workflows. The runner removes only clean trees at their original commit, retains branches, and reports state, tracked diff and untracked names in `worktrees`. Codex leaves edits for root. Callers manage isolation and cleanup of any supplied checkout.

Regenerate and verify the Claude fallback with `node scripts/workflows/tiers.mjs --write` and `node scripts/workflows/tiers.mjs --check`. Compare per-call model and backend behavior with `node --test tests/xhost/workflow-tiers tests/xhost/workflows`.

## Ratio packages

`swarm-roadmap` has no adapter: a host without a workflow runner follows [the swarm train](../skills/swarm/train.md#hosts-without-a-workflow-runner) by hand. The seven `[ratio.packages]` adapters accept JSON arguments, return JSON reports, and use typed Doctrine agents through `std:workflow`. Writers report local worktree changes and require critic convergence before `agents.merge`. The `ratio` CI job builds the release pinned in `.github/ratio-pin.json`. `node .github/ratio-packages.mjs <ratio program>` checks each package and requires a passing test. For a single package, run:

```sh
ratio check orchestrations/migrate ratio/wf_support
ratio test orchestrations/migrate --with ratio/wf_support
```

The packages are experimental pending the Imperium pack loader. Innovate decodes legacy fixture `test` as `experiment` because Ratio reserves `test`, and its judge brief keeps `test`. Missing and failed replies remain failures.

Adapters use caller permissions. With `baseSha` set and `commitOnly` off, the single-node writer prompt requires coordinate confirmation. Chains validate a full SHA. Root owns readiness and merge. A wrong or absent child ID leaves open PR or handoff scopes reserved for root. Live reservation and package lookup remain unverified.

### Trace parity

`node .github/ratio-parity.mjs --verify <ratio program>` compares fake-host tapes across all fixture tiers of the seven packages. Tapes capture call count, order, nested concurrency, phase, label, agent, isolation, model role, and prompt hash. Child calls also compare operation name, argument hash and concurrent starts. `ratio test` checks results or shared handoff fields and the physical Ratio child target.

Triage adds `checks.fixture.json` to reach agents. Roadmap checks JavaScript's `implement-node` selector and Ratio's `user:implement-node` target. JavaScript tests cover both fallback outcomes. Change review checks exact-head validation routing with no dispatch. Implement-node checks the shared commit-only, no-builds path, with separate checks for each host's default writer authority and root handoff. The Innovate smoke test records five native start attempts refused by the testing host. Effort and general failure fixtures are outside trace parity.

### Strict reply format

Pass `replyFormat: "ratio-strict-v1"` on the mirrored routes of all seven packages. The offline fake runner supports it:

```sh
node scripts/workflows/run.mjs migrate --backend fake --args '{"transform":"Rename a caller","tier":1,"replyFormat":"ratio-strict-v1"}'
```

Antigravity forwards the exact schema. Codex and Gemini CLI reject v1 before dispatch. V1 covers single-node implement-node, standard and exact-head validation-only review, and mirrored migrate, innovate, research, triage-ci and swarm-review. Use the default for chains, improvement review and small-diff review. Both hosts refuse v1 chains before starting workers.

Strict roadmap forwards the version and requests a single-node receipt carrying revision, PR or worktree location, acceptance and root handoff. Stacking requires the assigned branch, a reviewed commit, no unresolved findings or unreviewed fixes, and a pass for each requested check. Malformed receipts and open PR, handoff or push signals retain the write reservation.

The native compiler exports the typed report schemas, including the child receipt. JavaScript dispatch uses those exact schemas and validates closed records. Innovate maps wire `experiment` to the judge's `test`. Implement-node can omit `pr` when no draft exists. The default JavaScript format retains extension fields and its goldens.

Pinned CI compares strict schema and prompt hashes, call order and concurrency at every fixture tier, including check triage, blind research, and validation-only review and hold. A schema-only change must fail even when the fixture still validates. The physical Ratio target has a separate check from the logical receipt.

Shared prompts for innovate, migrate and commit-only implement-node live in `prompts.json`. Regenerate them and parity fixtures with `node .github/ratio-parity.mjs --write`. A Node test checks that generated files are current.
