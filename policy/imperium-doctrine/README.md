# Imperium Doctrine

A Claude Code workflow and plugin for coding agents. It defines how a root agent plans, delegates and integrates as the only coordinator, and how leaf subagents execute narrow or wide goals, using assignment profiles, domain workflows (research, debugging, security, browser verification and others), shared guides, and selectable root personalities. [`AGENTS.md`](AGENTS.md) is the small entry point every agent loads: it owns shared priority and loading rules and routes root to the [root workflow](workflows/AGENTS.root.md) and each leaf to the narrow [leaf entrance](workflows/AGENTS.leaf.md); both carry trigger-to-section indexes ([root owner index](workflows/AGENTS.root.md#owner-index), [leaf index](workflows/AGENTS.leaf.md#leaf-index)), so agents load only the sections their task triggers. Host-specific tool mappings live in the [host adapters](hosts/README.md).

## Setup

Point your host at this repository from a personal, user-level instruction file so the workflow applies in every project. Use absolute paths. Keep the personal file minimal and leave policy in this repository.

The examples use `D:/Git Repositories/Imperium-Doctrine`; substitute the path of your clone.

### Claude Code (CLI and desktop app)

Add an eager import of this repository's [`CLAUDE.md`](CLAUDE.md) to your personal `~/.claude/CLAUDE.md` (Windows: `C:\Users\<you>\.claude\CLAUDE.md`), using the absolute path with spaces escaped:

```markdown
@D:/Git\ Repositories/Imperium-Doctrine/CLAUDE.md
```

The root personality is a separate plugin option; see [Choosing a personality](#choosing-a-personality). The repository `CLAUDE.md` imports `AGENTS.md` and points to the Claude Code host adapter. Imports are eager; companion links inside `AGENTS.md` are not, and are resolved relative to the file that contains them. Details, including how subagents inherit the instructions, are in the [Claude Code adapter](hosts/claude-code.md#loading).

### Plugin (hooks and skills)

Install the `doctrine` plugin, which ships the enforcement hooks (git guards, leaf push and spawn denial, root intake gate and per-prompt reminder, structured result gate, lesson capture, root personality injection) and the procedure skills:

```text
/plugin install doctrine --marketplace Densetsu152637/Imperium-Doctrine
```

Or from a shell: `claude plugin marketplace add Densetsu152637/Imperium-Doctrine`, then `claude plugin install doctrine@imperium-doctrine`. Run `claude plugin update doctrine` after pulling so the installed copy matches your checkout.

### Other hosts (Codex, Antigravity, generic)

Claude Code installs are unchanged. For OpenAI Codex, follow the [local marketplace installation guide](hosts/codex.md#local-plugin-installation). Registration and installation were exercised with Codex CLI 0.179.0-alpha.5.1; app-server inspection of that build found 24 plugin skill paths and two hooks; the package now generates more. This checks discovery. It does not exercise a model session. Review hook sources and grant trust in the Codex CLI manually. Google Antigravity and generic host packages are also offline-built and have no live validation.

```text
node scripts/hosts/host-build.mjs --list
node scripts/hosts/host-build.mjs --build --host codex --out dist/hosts
node scripts/hosts/host-build.mjs --verify dist/hosts/codex
node scripts/hosts/host-install.mjs --pack dist/hosts/codex --target <your project> --dry-run
```

Drop `--dry-run` to install into a project. For a Codex plugin, use the marketplace guide above instead. The installer verifies the package against its `generated.lock`, refuses paths that escape the target, and refuses to overwrite a differing file unless `--overwrite` is given (the original is then backed up). Agents inherit the host's model and effort; pass `--tiers <file>` to `--build` to pin a tier to a model or effort. The root persona is opt-in on these hosts, and each adapter lists which guards run as hooks, commands or manual checks. Per-host details: [`hosts/README.md`](hosts/README.md), [Codex](hosts/codex.md), [Antigravity](hosts/antigravity.md), [generic](hosts/generic.md).

### Link-reference alternative

If your personal instruction file or host does not support `@` imports, reference the entry point with a link instead:

```markdown
# Custom workflow

Read [AGENT-INSTRUCTIONS](D:/Git Repositories/Imperium-Doctrine/AGENTS.md) and assume its configuration.

Resolve companion links relative to the instruction file that contains them.
```

Links load lazily: the agent opens `AGENTS.md`, then each companion only when needed. The "Resolve companion links" line stops the agent resolving the relative links in `AGENTS.md` against your personal file's directory.

### Local paths

Machine-specific paths, such as where worktrees go, live in the gitignored [`local-paths/`](local-paths/README.md) folder. Setup and supported files are in its README.

## Merge evidence

The `merge_evidence` option of the `doctrine` plugin (`/config`) is `local-proof` (default) or `hosted-ci`: whether an ordinary pull request into a release train merges on local evidence or waits for hosted CI. A project line or `local-paths/overrides.md` can set it too, and the strictest value wins; see [merge evidence](skills/git-publication/SKILL.md#merge-evidence).

## Choosing a personality

The top-level root can use one conversational personality. Select it with the `personality` option of the `doctrine` plugin, set through `/config` (stored in your user settings under `pluginConfigs`; fallback file `${CLAUDE_PLUGIN_DATA}/personality.txt`), naming a file from the [personality catalogue](personalities/catalogue.md). The plugin's SessionStart hook injects the chosen file and the voice rules into the main session only. With no selection root uses a neutral tone; the rules are in [personality selection](personalities/README.md#selection). Personalities affect only the root's conversational tone, never deliverables, and subagents never receive them.

## Repository layout

- [`workflows/`](workflows): role and domain workflows; the [root owner index](workflows/AGENTS.root.md#owner-index) and [leaf index](workflows/AGENTS.leaf.md#leaf-index) map triggers to sections; the built-in workflow scripts (`*.js`, [workflow scripts](guides/workflow-scripts.md)) run swarms.
- [`agents/`](agents): the plugin agents, one per assignment profile (explorer, implementer, tester, documenter, critic, and the domain profiles), dispatched as `doctrine:<profile>`; each body is the profile and each domain profile preloads its skill.
- [`profiles/`](profiles/README.md): the profile catalogue root uses to choose an agent; the old profile files are stubs that point to `agents/`.
- [`skills/`](skills): the procedure skills, loaded with the Skill tool on trigger: the domain workflows, operations, coding standards with conventions, per-language guides, a performance review guide, maintainability and design guides, pattern guides, writing and onboarding (`doctrine:coding`), Git usage, environment configuration, CI and shared hardware (including build output), containers, GitHub Actions, worktrees, and the root-only skills.
- [`guides/`](guides/README.md): shared guidance that stays a file (validation, host adapters), reached through the two indexes above; the guides that moved into skills keep stubs at their old paths.
- [`personalities/`](personalities/README.md): selectable root conversation personalities: selection rules, [voice strength](personalities/voice.md) and the [catalogue](personalities/catalogue.md).
- [`local-paths/`](local-paths/README.md): gitignored per-user machine paths the workflow resolves, such as the worktree location or plan tier.
- [`templates/`](templates): subagent brief and result templates, plus the failure-entry, dependency-graph plan and migration plan templates.
- [`evals/`](evals/README.md): `claude plugin eval` cases and the coverage policy every skill is checked against.
- [`learning/`](learning/README.md): maintenance rules and the catalogue of reusable failure lessons.
- [`scripts/`](scripts/README.md): the docs checker, the session usage report, the report inbox rollup, the persistent work ledger and the hook scripts.

## Changelog

See [CHANGELOG-0.25.md](CHANGELOG-0.25.md) for the 0.25.1 release and [CHANGELOG-0.24.md](CHANGELOG-0.24.md) for earlier releases. The eight [Ratio workflow adapters](orchestrations/README.md#ratio-packages) are experimental. CI compares traces for all eight; live integration with the Imperium pack loader remains unverified.

## Licence

[AGPL + No AI License](LICENSE)
