# Onboarding to a repository

Role: shared. Lane: core. Load when: doing first work in an unfamiliar repository, handling a package manager identification request, auditing inherited conventions, identifying which installed copy the active host loads, or listing installed and available skills, workflows, agents and hooks.

## Baseline

Follow this baseline for first work in an unfamiliar repository and for a standalone package manager identification request.

- Establish the repository, checkout and workspace in scope. If the repository or workspace cannot be identified, request its path before inspecting package-manager evidence. Collect it on demand.
- Read the project instructions (`CLAUDE.md`, `AGENTS.md`, `CONTRIBUTING`), the README, the package or build manifests and the CI workflow files before changing anything. Identify the languages, frameworks and relevant guides from those files.
- Resolve the workspace and verify the package manager using [package-manager evidence](#package-manager-evidence) before selecting or running any check that depends on it. While the choice remains unresolved, leave manager-dependent checks unrun and continue any permitted independent checks.
- Run the baseline checks (build, lint, tests) on the unchanged revision, or the subset CI runs, subject to [CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks) and standing permissions. Use existing hosted results for that revision when available. Record preexisting failures with their output and mark checks that lack evidence as unverified.
- Report a short command map (install, build, test, lint, run) with the evidence for each. If commands depend on unresolved evidence or cannot run under current permissions, record which were unrun and why. Propose adding it to project guidance when doing so would extend the task.

## Package-manager evidence

For the workspace in scope, record separate entries for the explicit user request, the manifest's `packageManager` name and version if applicable, each committed lockfile path, and the CI command and its working directory. Mark missing or malformed entries. A lone lockfile is a clue. Verify that it belongs to this workspace and corroborate it with project guidance, a manifest or CI. A command for a sibling workspace is evidence about that workspace only.

When evidence agrees, report that manager and its paths. When signals conflict, show each source and what it says. Look for an explanation in the workspace configuration, CI working directory or a documented migration. If still unresolved, say so and leave affected commands unrun. Obtain a decision when a needed command depends on it. Use read-only inspection for identification.

For example, the user asks for npm in `web/`, `web/package.json` declares `pnpm@9.15.0`, `web/package-lock.json` is committed, and CI runs pnpm from `web/`. Report all four facts and check for migration guidance. Until the conflict is resolved, leave manager-dependent baseline commands unrun and defer install and lockfile changes. If the same npm lockfile and command belong to a separate workspace, they do not conflict with the verified pnpm choice in `web/`.

## Project guidance

Use a few representative files to infer ordinary conventions for layout, naming, error handling and test style under [coding standards](SKILL.md#apply-these-rules). If a consequential ambiguity remains, cite the conflicting evidence and ask for a decision while continuing independent work. For a convention audit, compare the supplied diff or files with the approved rules and representative files in the affected area and report deviations with paths.

Treat the project's approved guidance as its single authoritative style-rules file. When it already exists, adapt that file in place for approved conventions. If the project uses host entry files, point them at that authority where needed. Make routine edits within authorized scope directly. If establishing authority or changing an approved convention requires a project decision, surface that decision before changing the rules.

## Active host copy

Identify the active host and use its [host adapter](../../hosts/README.md) to follow the active loader or registration to the pack path. When several copies exist, report the resolved path and recorded version if available. If the loader or registration does not distinguish the copies, report the evidence needed to resolve it. This inspection can answer which copy loads without a setup preview.

For an authorized host setup preview, verify the active host and actual target path before previewing, then compare its existing guidance and permissions with the proposed changes. If the loaded copy or target remains unclear, report the missing evidence and defer the preview.

## Installed and available components

Listing is read-only and gives no authority to install, enable, trust, load or run anything. For repository fit use [repository host inventory](#repository-host-inventory), for pre-enable review [agent tooling](../security-assessment/SKILL.md#agent-tooling), for one hook [hook declarations](../environment-configuration/SKILL.md#inspect-hook-declarations).

1. Fix host, profile, directory and pack revision. Name sources: [active host copy](#active-host-copy) (installed), the [host's](../../hosts/README.md) listing (discovered), marketplace or source tree (available).
2. Make one row per component and origin. Take locations from `hosts/<id>/host.json` (`skills.roots`, `agents.dir`, `agents.format`, `hooks.mode`) and its adapter. Without a packaged `host.json`, use the [adapter table](../../hosts/README.md#adapter-documents) (Agents column), the adapter or that revision's source `host.json`; Generic has no hooks. Imperium has no `host.json`; read `imperium-workflow.toml`, whose `[ratio.packages]` registers its workflows (`wf_support` is a library), and take agents, skills and hooks from its live listing, else `unknown`. Codex plugins register `skills/` and their `hooks/hooks.json`; standalone Codex uses `.agents/skills` stubs; Generic reads `skills/`. `agents/*.md` and `workflows/*.js` are the Claude Code layout, possibly unregistered elsewhere: Codex registers `.codex/agents/doctrine-<name>.toml`, Antigravity `.agents/agents/doctrine-<name>.md`. A generated stub or entry and its target are one row under the registered ID. A template such as `hooks.example.json` is `available`, not `installed`. A kind the host lacks (`agents.format` or `hooks.mode` `none`) is `unsupported`. Provenance is origin, revision or version, and locator.
3. Enablement is `enabled` or `disabled` only when host state for this scope names the entry, or its plugin or package (inherited: `disabled (plugin listing L1)`). A file proves only presence; otherwise write `unknown`, as for unread Codex hook trust. Sources: `claude plugin list --json` (`--available` adds marketplace entries); Codex `skills/list`, in its adapter.
4. Evaluation is `recorded` if a result names the component, revision, date, run condition and outcome. It is `stale` if the revision differs, `case only` if a case such as `evals/<name>-skill/` has no result, else `not found` with places searched. Built host packages omit `evals/`, so look for cases and results in the source checkout at the installed revision. If that is unavailable, write `unknown` and report the unread source as a gap, not `not found`. `evals/results/` is uncommitted, so its absence proves nothing.
5. Before delivering, check that: rows citing each source match its components per kind; each `enabled` or `disabled` cites host state; each `recorded` or `stale` cites a revision; no secrets or launcher arguments appear. Report an unreadable source as a gap, never as empty.

A synthetic listing:

| Kind | ID | Provenance | Presence | Enablement | Evaluation |
| --- | --- | --- | --- | --- | --- |
| skill | draft-review | editor-tools@41 | installed | enabled (listing L1) | recorded (run R3, revision 41, 2026-11-04, plugin on, 3/3 pass) |
| skill | draft-review | team-tools@7 | available | unknown | not found (results folder, CI runs) |
| agent | reviewer | editor-tools@41 | installed | unknown | case only |
| hook | shell guard | editor-tools@41 | installed | disabled (hook panel P2) | stale (run R1, revision 40) |
| workflow | review-pass | editor-tools@41 | installed | disabled (plugin listing L2) | unknown |

## Repository host inventory

To recommend what the host should offer this repository, start with the [active host copy](#active-host-copy), the repository's manifests, representative source files and CI, and the supplied host manifest or registration list. Record each entry's repository evidence and installed or registered location. An installed file proves presence on disk. Verify load or discovery with the host adapter where exposed.

Return a before/proposed table. Use **keep** for shared rules or guidance required here, **discoverable** for relevant guidance to load when its trigger applies, **mismatched** for guidance whose domain has no supporting evidence in this repository, and **unknown** when purpose, ownership or availability cannot be established. Preserve required shared rules. Leave unknown custom hooks untouched and report absent or disagreeing evidence. If the host supports [whole packs only](../../hosts/README.md#installing-packages), mark selective installation unsupported. The table is advice for this repository.

The example uses a TypeScript-only repository identified from its package manifest and source files.

| Entry | Before | Proposed | Evidence and action |
| --- | --- | --- | --- |
| Shared root rules | Listed in the install manifest | Keep | The loader points to these required rules. |
| TypeScript guidance | Present in the pack | Discoverable | The repository uses TypeScript. Load this guidance on demand. |
| Go guidance | Listed in the same pack | Mismatched | There is no supporting Go evidence. On this whole-pack host, leave installed. |
| Custom hook | Supplied registration, absent from the managed manifest | Unknown | Its purpose and owner are unverified. Leave untouched. |

Use the adapter to compare the manifest or registration with the actual target and list missing or changed entries. For a whole-pack host, check the full roster before an authorized preview. Verify root and leaf access to the shared rules and verify discovery of the relevant guidance using the active host's supported controls. With only offline evidence, report the file and manifest checks and leave native discovery unverified.

## First-entry trace

For architecture orientation or an unfamiliar first change, map the relevant entry points and follow one representative input from a real command, route or handler into the code that owns the behavior. Start from a manifest, CI invocation or runtime registration, check each call or registration, and name the existing test or observable result. If a link in the trace cannot be verified, identify the missing edge and bound the map to the verified portion.

For a link-validation change here, `.github/workflows/docs.yml` invokes `scripts/check-docs.mjs`, whose check calls `checkMarkdownFile` in `scripts/check-docs/file-rules.mjs` and reaches `checkLinks`. The broken-link case in `tests/check-docs/cases.mjs` exercises that CLI with a missing target and checks for exit 1 and the file-and-line diagnostic. A similarly named fixture without a production caller cannot establish the entry path.


## Release inventory

Use the candidate commit, its proposed package file list and a read-only listing of the exact staged artifact. Record the package or channel, revision, artifact digest and listing source. Without the bytes or a trustworthy listing, mark actual inclusion unverified.

1. Start with paths tracked at the candidate commit in scope. Record which inputs the current build or consumer references and which it explicitly retires. Keep unreferenced or ambiguous legacy files unresolved until an owner or contemporaneous record explains them. Neither inventory nor enumerate external archives.
2. Classify origin independently for each relevant path or component. Use first-party source history, a generator declaration or reproducible mapping, or local vendor evidence such as a library header and bundled license. A directory name, spelling match or generated-looking suffix is only a clue. For a vendored component, record its location, upstream identity, license locator, local owner and version evidence. Infer a version only when two independent local markers agree, such as an upstream version macro and bundled upstream release notes. Copies of one marker count once. Missing or conflicting markers leave the version unknown. A license identifies terms for the material it covers. It does not establish a version or clear unrelated files.
3. Compare the proposed list and exact artifact listing in both directions. Report expected entries missing from the bytes, actual entries absent from the proposal, and tracked inputs absent from both with their dispositions. For renamed or generated entries, record the input-to-output mapping. Keep identity differences and any bytes checks separate from path membership. Use a redacted locator in shared reports for unexpected private material.
4. Record a row per relevant path or group with source evidence, class, owner, disposition, proposed and observed inclusion, and the discrepancy or next action. The packaging owner traces extra or missing paths to the selection rules and prepares a fresh preview if authorized; the source owner resolves missing origin, version or license evidence. Recheck revised evidence against the new artifact identity. Hand holds to the [release reviewer](../operations/release.md#staged-release-rehearsal) under the existing release gates.

### Worked file inventory

Synthetic review of `sprout-rules` on the preview channel. C is the pinned candidate commit and P is the SHA-256 of the staged export whose members were listed. The proposed manifest and export were collected separately. The loader record selects the active rule, the retirement record retains the shim for migration history, and the generator record maps the rule to the index. The translation has no origin record. The external archive is outside C's repository and unopened.

| Path or locator | Class | Disposition | Owner | Evidence | Proposed | In export |
| --- | --- | --- | --- | --- | --- | --- |
| compat/retired.txt | first-party | tracked retired | Rules | retirement record | no | no |
| docs/petal.txt | first-party | repository only | Docs | local history, unrelated name match | no | no |
| generated/index.json | generated | missing from export | Packaging | generator record maps rules/active.txt | yes | no |
| rules/active.txt | first-party | active | Rules | loader record | yes | yes |
| translations/old.txt | unknown | provenance unverified | Rules | source record unavailable | no | no |
| vendor/petal/LICENSE | vendored | included | Vendor intake | bundled license for Petal | yes | yes |
| vendor/petal/RELEASES.txt | vendored | repository only | Vendor intake | upstream release notes | no | no |
| vendor/petal/petal.h | vendored | included | Vendor intake | Petal 2.4.1 inferred from header and release notes | yes | yes |
| Private entry (redacted) | unknown | unexpected in export | Packaging | staged entry list | no | yes |

Hold P before extraction. Packaging traces the missing index and unexpected entry to the selection rules and obtains a new export when authorized. With only the index restored, the unexpected entry still holds the rehearsal. A corrected export with clean paths and unavailable network isolation also holds. If the Petal release notes are missing or disagree with the header, Vendor intake records the version as unknown and seeks corroboration. Report synthetic evidence as such. Actual packaging, native behavior and release acceptance each require their own evidence.
