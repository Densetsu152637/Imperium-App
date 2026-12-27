# Host adapters index

Role: shared. Lane: core. Load when: choosing, checking or diagnosing a host adapter, or mapping a host-neutral term to a host control.

Doctrine text is host-neutral: it names roles, tiers and controls, not tools. Each host has one adapter document that maps those terms to what the host offers, and one registry entry (`hosts/<id>/host.json`, schema `hosts/host.schema.json`) that says what the host loads, which guards it runs as hooks and how its package is built. An adapter changes no policy, authority or priority.

## Adapter documents

Adapter documents are named here as code spans, not links, because each is packaged only for its own host (and `hosts/generic.md`, the fallback, for every host).

| Host | Adapter | Lane | Entry | Agents | Tiers | State |
| ---- | ------- | ---- | ----- | ------ | ----- | ----- |
| Google Antigravity | `hosts/antigravity.md` | antigravity | rules-file | markdown-frontmatter | inherit | unverified |
| Claude Code | `hosts/claude-code.md` | claude | plugin | markdown-frontmatter | claude-map | verified live |
| OpenAI Codex | `hosts/codex.md` | codex | agents-md | toml | inherit | unverified |
| Generic AGENTS.md host | `hosts/generic.md` | core | agents-md | none | inherit | offline only |

Imperium loads its [host entry](../IMPERIUM.md) from the IWC 1.2 manifest. It consumes the workflow checkout directly.

A host with no adapter of its own uses the generic fallback. A control that is absent from the live tool list is unavailable, whatever the adapter says.

## Host-neutral terms

| Term | Meaning | Host mapping lives in |
| ---- | ------- | --------------------- |
| Dispatch | start a leaf with a brief and read its result | the host's adapter, section on dispatch and agents |
| Fresh context | a leaf starts without root's conversation | the host's adapter, section on dispatch and agents |
| Tier | economy, specialist or frontier capability class; agents default to economy or specialist | the host's adapter, section on model and effort |
| Effort | how much reasoning a model spends | the host's adapter, section on model and effort |
| Guard | a rule enforced by the host as a hook where it has hooks, else a documented text rule | the registry `guards` map and the host's adapter |
| Worktree | a separate checkout for one writer | the host's adapter, section on worktrees |
| Cancellation | stopping a running leaf | the host's adapter, section on dispatch and agents |
| Send-message control | message a listed peer or a returned agent ID; the agent-listing control resolves listed peers | the host's adapter, section on dispatch and agents |
| Hardware lock tool | the cross-session lease on cpu, ram, gpu, vram and disks | the host's adapter, section on the hardware lock |

Where a host has no native control for a term, its adapter says so and Doctrine's text rule applies.

## Comparing host capabilities

Start with the selected adapter, its registry entry, the package revision and the host version. Record the exact feature and the evidence path before comparing hosts. Root uses the comparison to choose a supported target or decide what evidence a release needs. A leaf follows its assigned adapter and returns evidence or an unavailable capability to root.

| Evidence | What to record |
| --- | --- |
| Native | Host version, loader, exact packaged path and observed action. For example, the Codex adapter records the version that discovered its skills. Agent execution needs its own evidence. |
| Adapter-backed | Shipped mapping and the offline result. For example, the Antigravity package contains a hook template. Its presence establishes that the builder rendered it. |
| Advisory | Instruction or manual check and the role responsible for applying it. The generic fallback routes both roles through Markdown and calls for manual review where hooks are unavailable. |
| Unknown | Missing version, loader, login or run. Keep an unresolved native outcome open even when the package passes structural checks. |

For the same Git guard operation, compare the delivery mode, packaged entry and evidence:

| Host | Delivery | Packaged evidence and limits |
| --- | --- | --- |
| Generic | Command fallback. The registry declares no native hook. | The package includes `scripts/hooks/doctrine-check.mjs`. There is no package-provided pre-tool hook. |
| Antigravity | Opt-in native pre-tool hook template. | The package renders `hooks.example.json` with a command handler. Rendering is verified offline. Activation and native execution remain unknown. |

Propose a capability in the narrowest surface that can deliver it. Use the governing instruction for a standing rule, a skill for a repeatable procedure and a local command for one bounded operation. At design review, justify a persistent connector only for a recurring structured operation that these surfaces cannot supply. Record the operation, its owner and the existing access boundary.

## Checking a destination projection

From the checkout, run `node scripts/hosts/host-build.mjs --lint` for packaged paths, anchors and existing instruction checks. For Codex, lint also checks generated skill frontmatter and supported shell examples in the projected skill. Review any affected destination content outside those checks. A source path or successful link check alone cannot establish a destination contract.

1. For a Codex skill, pair its generated `.agents/skills/<name>/SKILL.md` with `skills/<name>/SKILL.md`. Compare the generated stub's frontmatter with the existing generator's `name` and `description` fields. A source-only field such as `argument-hint` carried into the stub is an unsupported projection key. An invalid value in a supported field is a shape error.
2. Follow the stub to the packaged skill body. In Bash or sh, a standalone `printf "%s\n" "$ARGUMENTS"` expands the variable. A single-quoted argument is literal and a comment does not run. The linter checks complete Bash and sh fences containing only standalone `printf` examples with the literal `%s\n` format and one placeholder argument, blank lines or comments. If a shell-labeled fence mentions the placeholder and contains syntax outside that subset, such as a quoted here-document or PowerShell, review the whole example against its shell's quoting rules. A lint pass leaves those examples unverified. Inspect examples without executing them.
3. Report destination path and line plus source path, along with the unsupported key or substitution. Fix the canonical content or have the adapter owner correct the generator, then render again and repeat the failing check. Use `--lint --pack-dir <dir>` to repeat the same checks on a built Codex package. Native loading stays subject to the selected host's own evidence.

## Resolving the effective state directory

Before a state read or write, inspect the approved command's effective environment for the selected project and host. The state resolver uses an explicit `DOCTRINE_DATA_DIR` first, then `CLAUDE_PLUGIN_DATA`, then the host default selected by `DOCTRINE_HOST`. The generic and Codex defaults both resolve to `~/.doctrine`. Capture which setting selected the root. Resolve relative paths from the command's actual working directory and check filesystem aliases before comparing roots.

Compare the resolved root with the approved root for the project and the other host or project roots that should be separate. If an inherited override or default selects another project's root, stop before writes or reading its records. Return the conflicting setting and a redacted root identifier to the owner. The same rule applies when the intended root is unknown.

Once the root matches, follow the existing inbox read scope. A leaf uses its assigned report path or pointer and returns only its own report. Root can inspect the approved session with `node scripts/inbox.mjs --session <id> --peek --json` and verify the returned directory before selecting the latest round for the task. The rollup reads all tasks' latest reports in the session, including sibling tasks. The `--peek` flag skips updating the read mark. For example, if Codex contains round 2 and a sibling task while generic contains round 3 for the same assigned task ID, root selects the round for the approved project. The leaf follows its own report pointer.

## Diagnosing a host mismatch

Use the [debugging workflow](../skills/debugging/SKILL.md#investigation) with the smallest read-only check that distinguishes the suspected causes. Keep the host version, packaged path, symptom and decisive output. When a workaround is confirmed, record its applicable and last known working versions plus its owner in the affected adapter's evidence.

| Symptom | First check | Next decision |
| --- | --- | --- |
| Stale context after compaction | Compare the active session, effective state directory and the packaged restore entry or documented fallback. | A shared root stops the read. When the restore path is absent, record the gap and use the adapter's existing recovery path. |
| Hook missing or ignored | Inspect the actual package entry and the selected loader's event, matcher and handler contract. | Report an unsupported key with its loader version and exact packaged path. Report a supported key with a wrong value type as malformed. If only the registry schema ran, keep native compatibility unknown. |
| Connector absent | Compare the selected adapter and current authorized tool inventory. | Record an unavailable control and refer configuration checks to the existing connector owner. |
| Install refused or skill missing | Check the package identity, lock and intended target. Then compare the generated entry to the selected loader's scan root. | Separate a damaged package from an intact package the loader has yet to discover. Use the existing installer checks before any authorized repair. |

### Comparing Claude manifest results

Use an approved, disposable fixture and the same exact Claude CLI version for both runs. Keep a known-good package as the control. Copy it into a second fixture, replace only the candidate manifest, and record the SHA-256 digest of each manifest at `.claude-plugin/plugin.json`. Use the installed version's documented native plugin validation command against each fixture. This check needs no install, hook activation or project session.

Capture the version, fixture-relative manifest path, digest, exit result and redacted field diagnostic. For example, if the control passes and the validator rejects a candidate field, attribute the difference to the candidate. If both fail, investigate the validator or fixture first. A successful JSON or package check stays structural evidence. If the native check cannot run in the approved fixture, record the native result as unknown.

## Adding a host

1. Add `hosts/<id>/host.json` (validated against `hosts/host.schema.json`) and an adapter document.
2. Tag the adapter document with the host's lane on its Role line, and keep host tool names inside it and out of core text.
3. Name the adapter document here as a code span.

## Building packages

Package selection skips existing generated packages inside an extracted source archive, including builds under a custom `--out` directory. It checks each package's lock metadata, file inventory and hashes and leaves neighboring source files eligible for selection. The builder refuses targets within an intact generated package. Rebuilding over an existing target also requires an intact generated package. If the target contains local changes you want to keep, choose a new output directory.

Run `node scripts/hosts/host-build.mjs --lint` to check generated Markdown and agent instructions for missing files, anchors and Claude-only controls across the non-Claude hosts. Add `--pack-dir dist/hosts/codex` to inspect a built package. This checks instructions independently of the lock hashes. Executable workflows have their own runner checks. Run `node scripts/agent-models.mjs --check --host all` to check default model selection against every registry entry.

`node scripts/hosts/host-build.mjs --build [--host <id>] [--out <dir>]` builds each host at `<out>/<id>` (default `dist/hosts`). Include core and host lanes plus `package.include`, subject to `package.exclude`. For hosts that do not load a Claude plugin, a link written through the plugin-root variable becomes a relative link, and a link to a file the package does not hold becomes plain text, so no packaged link points to a missing file. Nonstandard skill roots get stubs pointing to the real skills. Codex gets TOML agents and a plugin manifest, with inherited models or user `--tiers` overrides (see `hosts/codex.md`). The Antigravity package gets one generated agent file per Doctrine agent (`.agents/agents/doctrine-<name>.md`, `model: inherit` unless the same override file pins a tier to `flash` or `pro`) and a Doctrine-only index `antigravity-package.json`, not a host format (see `hosts/antigravity.md`). Generated agent links resolve relative to their files. Claude copies the selected lanes unchanged.

Each package carries a `generated.lock` of SHA-256 hashes; `--verify <dir>` checks a package against it, or an installed target against its `.doctrine-install.json` manifest (the files the manifest lists must be present and unchanged; other files are ignored). The lock proves two things only: that the package on disk is the one that was built (no file changed, added or removed since), and, in CI, that a fresh build reproduces the same lock, which is a determinism check. Match the reviewed digest separately for provenance.

The Codex, Antigravity and generic packages include the shared ledger, inbox, publication check, weekly survey, plan, changelog and usage-report commands under `scripts/`. In a shell running these commands, set `DOCTRINE_HOST` to the package ID to use `~/.doctrine` as the state directory. Set `DOCTRINE_DATA_DIR` to choose an explicit directory. Check the [effective state directory](#resolving-the-effective-state-directory) before switching hosts or projects.

## Installing packages

`node scripts/hosts/host-install.mjs --pack <dir> --target <dir> [--host <id>] [--overwrite] [--dry-run]` installs a built package offline to a local project or user directory. It creates missing parents after preflight. Claude installs its own plugin.

It first checks the package against its `generated.lock`, then checks every path before writing anything: only plain relative paths are accepted, nothing may resolve outside the target, no symlink may sit on a destination path, and every existing ancestor of a destination must be a directory, so a file where a folder should be refuses the install before the first write. Replacing a file requires `--overwrite` and a verified `.doctrine-backup/<timestamp>` copy. Writes use temporary files and renames. `.doctrine-install.json` records the host and installed hashes. Where a host's documented install location is unverified, pass the target explicitly; the installer never guesses one.

Preview the reviewed candidate with `--dry-run` and add `--overwrite` to inspect conflicts. The inventory reports missing, modified and unchanged managed files, or unknown ownership without a prior manifest. It hashes in chunks and lists nearby unowned files under declared parent paths, counting each directory once and protecting aliases of managed files. Check `truncated` before relying on the listing.

For authorized repair or retirement, retain the prior manifest and hashes, stop on stale references, and keep edited, unowned and private files. Require ownership evidence before cleaning up an interrupted copy. Verify the full profile and rollback before replay. For approved hosted smoke checks, bind the isolated public-entry result and its packaged imports to the built artifact digest. Check transitive reproducibility separately from direct pins.
