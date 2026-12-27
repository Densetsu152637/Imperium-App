# Release

Role: shared. Lane: core. Load when: versioning, tagging or publishing a package or artifact.

Apply the [operations shared rules](SKILL.md#shared-rules). A leaf prepares the release and reports. Root runs a tag push or publish only after the user authorizes it (gate 5) or under [release autonomy](#release-autonomy); the host git guard, where available, denies subagents the commands listed under its `publish` rule and does not prompt root, so root checks the authorization itself for every publish command.

<a id="release-autonomy"></a>Release autonomy: for an important feature, agents may bump a 0.x.y version (minor or patch) and root may push that release's tag without asking, reporting each such bump (version, tag, reason) to the user; this is the standing authorization for gate 5 in that case, and the other gates still apply where relevant. Version 1.0 or any later major version, a deploy, a publish to production or to a package registry, and a public launch always need the user's authorization.

Release gates, each checked and recorded before publishing:

1. The release commit is on a clean, up-to-date default branch (or the project's release branch).
2. CI is green on the exact SHA that will be tagged: the full matrix, every leg of every job, not only the standardised tests that gate integration merges ([CI merge gates](../ci-and-hardware/native-os-ci.md)). For a new merge commit, start this run by hand or from the tag: a release job.
3. Version, changelog entry and tag agree: the manifest version, the changelog heading and the planned tag name carry the same version, and version-pin tests (if any) match.
4. A dry-run publish (`npm publish --dry-run`, `cargo publish --dry-run`, `twine check`, a draft release or the ecosystem's equivalent) succeeds and lists the intended files only.
5. The user authorizes the irreversible publish, given the version, target registry and artifact list.
6. After publishing, install the released version from the registry in a clean environment and run a smoke check.
7. Record a rollback note: how to yank, deprecate or supersede the version, and what cannot be undone.

For gates 1-4 before and 6-7 after publishing, run `workflow release-gates`. Check by hand if unavailable or denied. It returns one row per gate and package (`pass`, `fail` or `unverified`), is read-only, takes only dry-run commands and returns `published: false`. Gate 5 (the owner's authorization) and the tag push stay with root: the workflow never publishes, tags or pushes, and a row it returns is evidence, not authorization.

For several packages, publish in dependency order (dependencies before their dependents) and confirm each is installable before the next.

## Release evidence review

The implementer records repository, release branch, version and candidate commit. The independent reviewer marks mismatches failed and missing evidence unverified. Hold publication and give root the next evidence owner.

1. Reconcile the proposed notes with the [contribution manifest](#release-notes-and-contribution-manifest).
2. Match the tag name, existing tag object and peeled commit with the candidate and hosted run. Verify the signature and approved signer when the repository requires signed tags. Match required shards by commit, run ID and attempt. Record each artifact name, digest and build run. Verify attestation subject digest and source revision with the project verifier. Match published read-back to those bytes and provenance. A missing required attestation is unverified. Preserve published identity and apply existing gates to a successor.
3. Record each destination, package, version, channel, source ref and commit, digest, preview or read-back, host smoke, approval or deferral and hold condition. Match the marketplace pin and metadata to the candidate. Staging approval leaves production pending. A publishing tag requires authority for both effects.
4. Match the staged package to a clean canary. Record the previous target, known-good evidence, fallback criteria and who can restore it. Missing canary or fallback evidence holds promotion. After an authorized move, check version and digest and report mismatches to the rollback owner.
5. Use the [worked review](#worked-release-review) and the gates above. Root records each authorized effect. A discussion or delivery receipt is evidence about an event. Follow [message authorization](../everyday-tasks/messages.md) for exact text, destination and any outbound action.

## Release notes and contribution manifest

1. From publication read-back, record the last version, tag and peeled commit per destination. Compare its reachable history with the candidate's. A verified first release uses an empty baseline and the full history. Missing history leaves the baseline unverified.
2. For each contribution, record its PR or change ID, landed commit, reachability, prior publication, fragment path, section and text. Use the forge merge commit for squashes. Accept only candidate-reachable, unpublished changes for this destination. Check prior notes for copies under different commits. Retain reasons for unmerged, outside-candidate, already released and unverified rows.
3. Before any consuming assembly, save the manifest and compare **pending accepted** fragment paths with the [dry-run input list](#changelog-fragments). Correct or hold any difference. In a disposable copy, assemble and compare the complete candidate version section, by section and text, with the union of prior and pending accepted entries. Hold missing, extra, duplicate or misgrouped entries. Empty pending input is valid when the full section matches prior accepted entries.
4. When assembly is verified, mark consumed rows assembled. Retain the manifest, checks and version section for later passes, including held rows. Recover and review missing prior evidence before consuming inputs. Derive separately required notes from the verified section and check version and entries. See the [worked contribution trace](#worked-contribution-trace).

## Worked contribution trace

For `1.4.0`, published `v1.3.0` points to B in the history R → B → M → C. The candidate is C.

| Claim | Evidence | Fragment | Result |
| --- | --- | --- | --- |
| PR #41 | Landed at M after B | connection-retry.md | Accept as Fixed |
| PR #42 | Open head U is absent from C | theme-switch.md | Hold as unmerged |
| PR #37 | R is reachable from B and shipped in v1.3.0 | welcome-tour.md | Hold as already released |

Only `connection-retry.md` enters the first assembly. If `welcome-tour.md` appears in the dry run, hold before it enters the `Added` group. The expected version section is:

```markdown
### 1.4.0 (unreleased)

#### Fixed

- Add a connection retry.
```

Retain the assembled PR #41 row. When PR #44 lands and only `session-restore.md` is pending, add `Added / Restore the session.` to the version section and retain the PR #41 entry. With no pending fragments on the next pass, both entries still match the saved manifest.

## Mobile release evidence

Apply the project's coverage requirements. Before mobile release, require passing tests on physical iOS and Android devices. Record each candidate revision, artifact digest, device model, OS, scenarios, result and locator. Use the [native CI guide](../ci-and-hardware/native-os-ci.md). An Android emulator result, a result for another build or no result leaves that platform unverified. Report it to root and hold until both physical results pass.

## Staged release rehearsal

Check SHA-256, [reconcile paths](../coding/onboarding.md#release-inventory) and verify network isolation before extraction, installation and smoke. Hold missing or unexpected paths, links and special entries. Install offline from checked bytes in a disposable host. Verify inventory and smoke-test outside checkout. Hold checkout fallback.

Compare approval, fresh read-back and final copy with [release-gates](../../workflows/release-gates.js) in `evidence` mode. A match grants no authority.

## Public repository export

1. Compare the manifest and archive preview with the approved staged tree, placeholder files and retained history. Review the license, setup instructions and contribution guidance. Run the public quick start with placeholders in a fresh profile without credentials. Separately run the gated variant without authorization and require denial. Name its support owner.
2. Have an independent reviewer check the staged tree and retained history for secrets, private identifiers, missing placeholders and formats that need manual review. Keep locators private under [secret handling](../environment-configuration/SKILL.md#secret-handling). A token present in retained history blocks the export. Revise within scope and review again. Root handles any separately authorized publication.

## Deployed readiness evidence

For each environment and artifact digest, record observation window, cadence, baseline, thresholds and locators for authorized HTTP, asset and stream checks. Assign integrity, operability and recovery findings to blockers, owners and rollback criteria. An unavailable or stale observation is unverified. Exceeding a threshold holds promotion.

## Worked release review

Base gates pass on C. P and W are package and web digests. I and A are mobile digests. Replace one record per near miss. The independent reviewer reports its result and owner to root.

| Check | Matching evidence passes | Adjacent hold | Owner |
| --- | --- | --- | --- |
| Provenance | Verifier accepts subject digest P and source revision C | Digest names the previous package. Fail. | Package build owner |
| Hosted run | Original tag object peels to C. All required shards succeeded at C in run 701, attempt 2 | Linux is from attempt 1. Unverified. | Hosted CI owner |
| Channel | Intended marketplace pin resolves to C with version 1.4.0. Canary uses P and the known-good prior target is recorded for fallback | Pin resolves to B and metadata 1.3.0. Fail. | Marketplace owner |
| Deployment | On staging at W, one-minute samples over ten minutes record HTTP 200, expected assets and a first stream event within 500 ms against a 300 ms baseline | Stream result unavailable. Unverified. | Deployment owner |
| Devices | Project coverage passes. iPhone 15 on iOS 18 and Pixel 8 on Android 15 pass sign-in and reconnect on C with I and A | Android evidence absent or names B and a different digest. Unverified. | Native validation owner |

## Changelog fragments

<a id="changelog-fragments"></a>On a release train, node PRs never edit the shared `CHANGELOG-<x.y>.md`, because every node PR appending to it conflicts with every other one after each merge. Instead:

1. Each node PR adds exactly one file, `changelog.d/<node-id-slug>.md`, and nothing else to the changelog. The file starts with front matter holding one line, `section: <name>`, where the name is one of `Added`, `Changed`, `Fixed`, `Removed`, `Security` or `Docs`, followed by the entry as one markdown bullet. Use lower-case letters, digits and hyphens in the file name, and the node ID as the slug (`DCT-CHANGELOG/fragments` becomes `dct-changelog-fragments.md`).
2. On the train PR or during release prep without a train, reconcile the [contribution manifest](#release-notes-and-contribution-manifest) before running `node scripts/changelog-assemble.mjs --version <x.y.z>`. The assembler merges the fragments into the version's section of `CHANGELOG-<x.y>.md` (appending `### <x.y.z> (unreleased)` when the heading is missing), groups entries by section in the order above and then by file name, and deletes the fragments it consumed. Commit the result with those deletions.
3. A bad fragment (no front matter, an unknown section, an empty entry, a heading line, or a file name that is not a slug) stops the assembler with exit code 1, lists every bad fragment and writes nothing. Fix the fragment in its PR and rerun. `--dry-run` lists the proposed input filenames without writing the version section.
4. Running the assembler with no fragments changes nothing, so it is safe to run again. Existing changelog entries are never rewritten. The cases that need a hand fix are a run that stopped after the changelog was written: a failed fragment deletion (exit 2, the message names the fragments still present), or an interruption (kill, crash, power loss) between the changelog rename and the last deletion, which prints nothing. To check, run `git diff CHANGELOG-<x.y>.md`: if the version section already holds the entries of fragments still in `changelog.d`, delete those fragments by hand before any rerun, because a rerun would assemble them twice.
5. A second run for the same version (fragments merged after the first assembly) appends another `#### <Section>` block under the same version heading instead of merging into the existing subsection. The result is valid markdown; merge the duplicate subsections by hand if the release notes need one heading per section.

A node PR based on `main` (not a train) also adds exactly one `changelog.d/<node-id-slug>.md` fragment and never edits `CHANGELOG-<x.y>.md`; the release prep assembles the fragments into that file.

The assembler is `node scripts/changelog-assemble.mjs --version <x.y.z> [--root <repo>] [--dry-run]`. It fills the entries in the fixed section order Added, Changed, Fixed, Removed, Security, Docs, then by file name, and exits 0 on success or no fragments, 1 on a bad fragment, 2 on a usage or I/O error. Run it from the project root or pass `--root`. The script is a pinned copy from [Imperium-Tools](https://github.com/Densetsu152637/Imperium-Tools); fix it there.
## Release-train prep

Run this checklist when a release train leaves. A train is the long-lived `release/<version>` branch that collects node PRs (release trains in the git publication skill). Root runs it before opening the train PR; a leaf may gather the evidence. Leaving a train does not authorize a release. The version bump still needs [release autonomy](#release-autonomy) or the user's authority, and the release gates apply.

1. **Version.** The train leaves when its nodes justify a 0.x.y bump, or when it holds 32 node PRs, whichever comes first. Pick it from the combined change. Record it and the reason.
2. **Pins.** Change every file that names the version in one commit on the train branch: the manifest, plugin metadata and version-pin tests. Search for the old version. Each file must match the chosen one.
3. **Changelog.** Reconcile the [contribution manifest](#release-notes-and-contribution-manifest) before consuming input. After [assembly](#changelog-fragments), consolidate duplicate or overlapping entries by hand. Require one entry per node, with the node ID in the entry. Hold `- Reconnect.` for node `N-41` and use `- N-41 Reconnect.`. Record the final text in the manifest and verify the complete version section after consolidation. Keep "(unreleased)" until the release commit.
4. **Bundling conflicts.** A critic reviews every conflict resolution made while bundling the nodes, before the train PR opens.
5. **Checks.** Run the cheap checks (docs, lint, typecheck) on the train branch head. The expensive suites run on the train PR under the [CI merge gates](../ci-and-hardware/native-os-ci.md). Confirm that every security-boundary node keeps its operating-system coverage on the train PR.
6. **Train PR.** Open one PR from `release/<version>` into the target branch. Its description states:
   - the version and the reason for it;
   - each node ID with its PR URL and merge commit;
   - the consolidated changelog section;
   - the validation evidence and CI links, naming any node whose CI was advisory;
   - the rollback point, which is the commit before the first train merge;
   - the release gates that are still open.
7. **Settle.** Merge the train PR only when its checks are green and the critic has converged on the merge resolutions. A failure gets a CI fix round, and the fix goes to the train branch.
