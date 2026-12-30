# Generic host adapter

Role: shared. Lane: core. Load when: running Doctrine in a host that reads AGENTS.md and has no adapter of its own.

This is the fallback for any host that loads an `AGENTS.md` at the repository root (or from a user-level instruction file) and offers an agent that reads files and runs shell commands. It assumes nothing else. Adapters change no policy, authority or priority; host system instructions and user settings take precedence, and a control absent from the live tool list is unavailable.

## Loading

- The installer places `AGENTS.md` where the host reads it. `AGENTS.md` routes to the workflow files by relative link; resolve links relative to the file that holds them and read a linked section only when its trigger applies.
- Skills are plain Markdown folders (`skills/<name>/SKILL.md`). Where the host has no skill loader, open the skill file that a trigger in the leaf index (`workflows/AGENTS.leaf.md`) or the owner index in `workflows/AGENTS.root.md` names; each file's frontmatter has its one-line description.
- Root's personality is opt-in: it is not loaded unless the user adds `personalities/<name>.md` to the instruction file.

## Dispatch and agents

- Where the host can start another agent with a fresh context, root dispatches leaves with the brief schema and reads the result file. Where it cannot, root executes each leaf role itself in sequence, loading that leaf's entrance (`workflows/AGENTS.leaf.md`) and profile before the work and returning to root duties after.
- Without agent definitions, a profile is the Markdown file `profiles/AGENTS.<profile>.md`; open it as the leaf's role.
- Do not run leaves in parallel unless the host documents that its agents are isolated from each other's working tree.

## Model and effort

Tiers inherit the host's current model and effort: Doctrine names a tier and the host runs whatever model the user selected. A user override file, `doctrine-tiers.json`, may map a tier to a host model name and effort; absent the file, nothing is overridden. Never infer capability or ranking from a model name.

## Guards

Use command checks where Node is available. Review the remaining rules manually.

- Git guard: no force-push, no stash, no history rewrite, no commit or push outside the assigned branch.
- Leaf guard: a leaf never dispatches, never pushes to a branch it does not own and never merges.
- Result gate: a leaf returns one result file in the schema before it stops.
- Request queue: this pack installs no hooks, so nothing is recorded and no turn is held. Run `node scripts/ledger.mjs queue --host generic --session <id> add "<request>"` for each owner request, and `list` before ending a turn.
- Intake gate, skill guard, output trim, prompt reminder and lesson capture: follow the owner file for each, applying it by hand.

From the pack root run `node scripts/hooks/doctrine-check.mjs` with `git "git status"`, `result <report-file>`, `skill-role <name> <role>` or `intake status`. Exit 2 gives a denial on stderr. Set `DOCTRINE_ROLE=leaf` for leaf commands. Intake reads an existing marker for `DOCTRINE_SESSION_ID`. If the host has no marker writer, verify intake manually. Set `DOCTRINE_HOST=generic` to use `~/.doctrine`. Explicit `DOCTRINE_DATA_DIR` then `CLAUDE_PLUGIN_DATA` take priority. Shell checks are best effort and leave the host sandbox in control.

## Worktrees

Create one checkout per writer with plain `git worktree add <path> -b <branch> <remote>/<base>` under the worktree location in [worktrees](../skills/worktrees/SKILL.md#parallel-work-and-worktrees), and remove it only after its branch is merged and clean.

## Hardware lock and CI

Assume no automatic lease. Before heavy runs, use the shared hardware fallback in `skills/ci-and-hardware/SKILL.md`. If session messaging is unavailable, tell root which resources need coordination. Use a host wait control if available or check the CI result before reporting success.

## Telemetry and usage

Use only the usage data the session exposes. Missing telemetry adds no dispatch limit. Give leaves a writable report location in the brief or use the inline result fallback.

## State

This adapter is offline only: nothing here was run against a live host.
