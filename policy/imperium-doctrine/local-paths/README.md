# Local paths

Per-user, machine-specific paths the workflow resolves. Everything in this folder except this README is gitignored, so your paths are never committed.

## How it works

- Each owner guide links the one file it needs and reads it only when its trigger applies. Agents use the owner override contract below when routing fixes, dispatching writers or coordinating builds.
- A missing file means the owner's default rule applies.
- Agents never create or edit these files unless you ask.

## Supported files

| File | Read by | Placeholders | Without the file |
| --- | --- | --- | --- |
| `worktrees.md` | [Worktrees](../skills/worktrees/SKILL.md#parallel-work-and-worktrees), when creating a worktree | `<repository-name>` (basename of the repository's top-level directory), `<branch>` (as-is, slashes included) | `<worktree root>/Git-Worktrees/<repository-name>/<branch>` outside every other checkout, or the host's managed-worktree path |
| `plan.md` | [Agent pool](../skills/dispatch/pool.md), when checking an explicit owner concurrency limit | none | No owner concurrency limit |
| `storage.md` | [Worktrees](../skills/worktrees/SKILL.md#parallel-work-and-worktrees) and [build output](../skills/ci-and-hardware/SKILL.md#build-output), when creating a worktree or building | `<repository-name>`, `<branch>` | Each missing line takes its default: worktrees at `worktrees.md`'s path, build output in the checkout, free-space floor 50 GB, build-cache cap 20 GB |

| `imperium.md` | [Imperium sessions](../skills/dispatch/imperium.md), when starting or steering a session from Claude Code | none | Use the environment already named in the local models file, or leave the session unstarted if the user has named no environment |
| `local-models.md` | [Local model eligibility](../skills/dispatch/imperium.md#eligibility); written by the model scout only when you ask | none | Hosted tiers only |

Configured paths still follow the owner's other rules; for worktrees, the path must end in `<repository-name>/<branch>` and stay outside every other checkout. In the Claude Code desktop app, keep Settings → Claude Code → worktree location matching `worktrees.md`; agents report a mismatch rather than picking one.

## Setup

Create the file in this folder with the path on its own line, for example `worktrees.md`:

```markdown
# Worktree location

`D:/Git-Worktrees/<repository-name>/<branch>`
```

PowerShell:

```powershell
Set-Content -Encoding utf8 local-paths/worktrees.md "# Worktree location`n`n``D:/Git-Worktrees/<repository-name>/<branch>``"
```

Bash:

```bash
printf '# Worktree location\n\n`%s`\n' 'D:/Git-Worktrees/<repository-name>/<branch>' > local-paths/worktrees.md
```

Plan, for example `plan.md` (an optional explicit limit on concurrent assignments, as `Subagent peak: N`):

```markdown
# Plan

`Subagent peak: 8`
```

PowerShell:

```powershell
Set-Content -Encoding utf8 local-paths/plan.md "# Plan`n`n``Subagent peak: 8``"
```

Bash:

```bash
printf '# Plan

`%s`
' 'Subagent peak: 8' > local-paths/plan.md
```

Storage tiers, for example `storage.md` (one item per line; the fast tier holds worktrees and build output, the bulk tier holds source checkouts and cold data such as model weights):

```markdown
# Storage

Fast tier: `F:` (NVMe SSD)
Bulk tier: `D:` (HDD)
Worktrees: `F:/Git-Worktrees/<repository-name>/<branch>`
Bulk worktrees: `D:/Git-Worktrees/<repository-name>/<branch>`
Build root: `F:/Build-Targets`
Free-space floor: `50 GB`
Build-cache cap: `20 GB`
Shared cache: `F:/Shared-Cache`
```

`Shared cache:` may appear on several lines; the build folder clean-up never deletes these folders or anything in or around them, and deletes nothing when this file is missing or names no build root.

Local models, for example `local-models.md` (proposed by `doctrine:model-scout` after benchmarking; one item per line):

```markdown
# Local models

Model: `qwen3-8b-instruct-q4_k_m`
Runtime: `llama.cpp`
Harness: `imperium mcp-serve`
Eligible: extraction, summarizing supplied text, classification
```

Imperium sessions use the environment you designate in `imperium.md`. The model and profile entries are optional. The dispatch profile rules still apply to Doctrine-governed sessions.

```markdown
# Imperium sessions

Environment: `my-local-workspace`
Model: `qwen3-8b-instruct-q4_k_m`
Profile: `native`
```

## Adding a setting

- One setting per file; keep each file to a couple of lines.
- Link the exact file from the owning guide, at the point the setting is used, with its placeholders and fallback.
- Add a row to the table above.
- Never link this README from agent-facing owners.

## Owner overrides

See the [owner override settings](../guides/owner-overrides.md).
