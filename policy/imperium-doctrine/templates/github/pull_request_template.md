## Summary

<!-- What this pull request does, in two or three short sentences. -->

## Linked issue

Fixes #

<!-- Put the number of the issue this PR closes after "Fixes #". Bugs are tracked as issues, not roadmap nodes. Delete the line if no issue applies. -->

## Kind

<!--
Tick one box and delete the other.
Node PR into the current release/<version> train: before merge into the train, the fast checks must be green (in this repository: the Docs workflow's Ubuntu jobs and its gate), security changes included; under local-proof merge evidence an ordinary PR instead carries its local-proof receipt and does not wait.
Train PR into <integration branch>: the full suite must be green on the train head (in this repository: every test and trace step of the Docs workflow in .github/workflows/docs.yml).
-->

- [ ] Node PR, into the current `release/<version>` train
- [ ] Train PR, into the integration branch

## Changes

<!-- One bullet per change. -->

## Validation

<!--
Node PR: the fast checks must be green before merge into the train (in this repository: node scripts/check-docs.mjs and node --test tests/check-docs); under local-proof merge evidence an ordinary PR instead carries its local-proof receipt. List each one and its result.
Train PR: the full suite must be green on the train head (in this repository: every test and trace step of the Docs workflow in .github/workflows/docs.yml). List each one and its result.
-->

<!-- Checks not run, and why: name each one and the reason. -->

## Risk and rollback

<!-- What could break, and how to undo this change (revert commit, config switch, or data step). -->

## Checklist

- [ ] Base is the current `release/<version>` train branch for a node PR, or `main`, the integration branch (a repository with a different integration branch names it here), for a train PR
- [ ] Affected docs are updated, or the PR says why none need it
- [ ] On a release train, the PR adds one `changelog.d/<node-id-slug>.md` fragment and leaves `CHANGELOG-<x.y>.md` untouched (see Changelog fragments in `skills/operations/release.md`); a PR whose base is `main` follows the non-train rule there
- [ ] No secrets, tokens, keys or private paths are in the diff or the description
- [ ] If this is a security PR, the description names the OS coverage it needs and the result on each (for a node PR into a train, the train PR runs that coverage: say so)
