# Google Antigravity host adapter

Role: shared. Lane: antigravity. Load when: running Doctrine in Google Antigravity, or mapping a host-neutral term to an Antigravity control.

Adapters change no policy, authority or priority; host system instructions and user settings take precedence. A control absent from the live tool list is unavailable. Host-neutral terms and the other adapters are indexed in `hosts/README.md`. Everything here follows the documented Antigravity formats and is unverified against a live host: the build is offline, so treat each path and field name below as a documented expectation and check it on first use.

## Loading

- `AGENTS.md` is the rules entry. Antigravity reads it from the workspace root (or the user-level rules location); the installer places it there (`node scripts/hosts/host-install.mjs --pack <dir> --target <dir>`). The offline fixture checks the generated entry against the 24,000-byte rules limit. The entry routes to the workflow files by relative link, so resolve links from the file that holds them and read a linked section only when its trigger applies.
- Skills are `skills/<name>/SKILL.md` folders. The package also carries one generated stub per skill under `.agents/skills/<name>/SKILL.md`, the root Antigravity scans, and each stub points at the real file. The package index `antigravity-package.json` is a Doctrine-only index (names the rules file, skill root and agent folder for people and tests); Antigravity does not read it and no host format defines it.
- Root's personality is opt-in: it is not loaded unless the user adds `personalities/<name>.md` to the rules.

## Dispatch and agents

- Each Doctrine agent profile is generated as an Antigravity custom agent, `.agents/agents/doctrine-<name>.md`: Markdown with `name`, `description` and `model` frontmatter, then the profile text. The `doctrine-` prefix keeps them apart from the host's built-in agents.
- Root dispatches a leaf by asking Antigravity to run the named agent with the brief schema, then reads the result file the leaf writes. A leaf starts without root's conversation (fresh context).
- Where subagents are not available in the session, root executes each leaf role itself in sequence, loading the leaf entrance (`workflows/AGENTS.leaf.md`) and profile before the work and returning to root duties after.
- Cancel a running leaf with Antigravity's own stop control. Message a peer or a returned agent only through the control that does so; where there is none, hand the text back through root.
- Never run two writers in one working tree. Documented, unverified: the host has a `branch` isolation setting for agents; Doctrine does not set it, so give each writer its own checkout (see Worktrees).

## Model and effort

Tiers inherit the host's model: a generated agent file sets `model: inherit`, so Antigravity runs whatever the user selected. The host documents `inherit`, `flash` and `pro` as the values. To pin a tier, write a tier override file (default name `doctrine-tiers.json`) and build with `node scripts/hosts/host-build.mjs --build --host antigravity --tiers doctrine-tiers.json`:

```json
{ "economy": { "model": "flash" }, "frontier": { "model": "pro" } }
```

Tiers are `economy`, `specialist` and `frontier`. A tier absent from the file stays `inherit`. The builder rejects an unknown tier, an unknown key or a model outside the three values. An `effort` key is accepted and ignored, because Antigravity documents no effort setting, so one file can serve several hosts. Never infer capability or ranking from a model name.

## Guards

The pack ships an opt-in [Antigravity hook](https://antigravity.google/docs/hooks.md) template. To enable it, replace `<absolute-pack-path>` in `hooks.example.json` with the trusted absolute install path using forward slashes, then merge the named entry into the workspace `.agents/hooks.json`. The shell guard denies with JSON and exit zero. A host launch failure can still allow a command.

- Git guard: no force-push, no stash, no history rewrite, no commit or push outside the assigned branch.
- Leaf guard: a leaf never dispatches, never pushes to a branch it does not own and never merges.
- Result gate: a leaf returns one result file in the schema before it stops.
- Request queue: no prompt or stop hook is wired on this host, so nothing is recorded and no turn is held. Run `node scripts/ledger.mjs queue --host antigravity --session <id> add "<request>"` for each owner request, and `list` before ending a turn.
- Intake gate, skill guard, output trim, prompt reminder and lesson capture: follow the owner file for each, applying it by hand.

From the pack root run `node scripts/hooks/doctrine-check.mjs` with `git "git status"`, `result <report-file>`, `skill-role <name> <role>` or `intake status`. Exit 2 gives a denial on stderr. Set `DOCTRINE_ROLE=leaf` for leaf commands. Intake reads an existing marker for `DOCTRINE_SESSION_ID`. If the host has no marker writer, verify intake manually. Set `DOCTRINE_HOST=antigravity` to use `~/.doctrine`. Explicit `DOCTRINE_DATA_DIR` then `CLAUDE_PLUGIN_DATA` take priority. Shell checks are best effort and leave the host sandbox in control.

## Worktrees

Create one checkout per writer with plain `git worktree add <path> -b <branch> <remote>/<base>` under the worktree location in [worktrees](../skills/worktrees/SKILL.md#parallel-work-and-worktrees), and remove it only after its branch is merged and clean.

## Hardware lock and CI

Assume no automatic lease. Before heavy runs, use the shared hardware fallback in `skills/ci-and-hardware/SKILL.md`. If session messaging is unavailable, tell root which resources need coordination. Use a host wait control if available or check the CI result before reporting success.

## Telemetry and usage

Use only the usage data the session exposes. Missing telemetry adds no dispatch limit. Give leaves a writable report location in the brief or use the inline result fallback.

## State

Unverified, offline build only. Not checked against a live Antigravity: the 24,000-byte rules limit, the `.agents/skills` and `.agents/agents` locations, the agent frontmatter keys, the `inherit|flash|pro` values, the `branch` isolation setting and the hook contracts. Fixtures in `tests/xhost/antigravity/` are written from the documented formats, not captured from a host.
