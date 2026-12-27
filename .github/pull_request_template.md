<!-- markdownlint-disable-file MD041 -->
## Summary

<!-- What this pull request does, in two or three short sentences. Link the roadmap phase or issue. -->

## Linked issue

Fixes #

<!-- Put the number of the issue this PR closes after "Fixes #". Bugs are tracked as issues, not roadmap nodes. Delete the line if no issue applies. -->

## Kind

<!-- Tick one box and delete the other. Release-train policy: a node pull request into `release/<version>` starts no hosted CI, so under `merge_evidence: local-proof` it merges on a verified local-proof receipt plus a converged critic, both on the exact head; a security change enters the train only after an independent review and local proof on its exact head, and a security change outside a train targets `experimental` and waits for its own hosted gates. The hosted gates run on the train's own pull request, which does not merge until they are read. The train's own pull request runs the full tests; a push of a release branch starts and publishes nothing. A train PR into the integration branch `experimental` needs the full suite green on the train head (`rust`, `web`, `python`, `server` and `deny` in `ci.yml`). -->

- [ ] Node PR into the current `release/<version>` train
- [ ] Train PR into the integration branch `experimental`

## Changes

<!-- One bullet per change. -->

## Behaviour

<!-- What users, clients, or other crates/packages now see. Note protocol, config, or mod-API changes. -->

## Validation

<!-- Release-train policy. Ordinary node PR (no hosted CI starts on it): under `merge_evidence: local-proof` a verified local-proof receipt plus a converged critic on the exact head; an already failed check on that head blocks. Security PR into a train: an independent review and local proof on its exact head (no hosted gate starts). Security PR into `experimental`: its own hosted gates must be green. Train PR: the full suite (`rust`, `web`, `python`, `server` and `deny` in `ci.yml`) must be green on the train head. List the jobs that ran and their result, or the receipt's head and verification result. -->

<!-- Checks not run, and why: name each one and the reason. -->

- [ ] `bash scripts/check-rust.sh` (if Rust changed)
- [ ] `bash scripts/check-web.sh` (if TypeScript changed)
- [ ] `bash scripts/check-python.sh` (if Python changed)
- [ ] Generated protocol types are up to date (if the protocol changed)

## Documentation

<!-- Docs updated in this PR, or why there is no documentation impact. If this PR changes UI, name the journeys it updates under `docs/journeys/` and confirm it follows `docs/22-ui-design-principles.md`. -->

## Risk and rollback

<!-- What could break, and how to undo this change (revert commit, config switch, or data step). -->

## Remaining work and risks

<!-- Follow-ups, known limitations, open questions. -->

## Checklist

- [ ] Base is the current `release/<version>` train branch for a node PR, or the integration branch `experimental` for a train PR
- [ ] Affected docs are updated, or the PR says why none need it
- [ ] No secrets, tokens, keys or private paths are in the diff or the description
- [ ] If this is a security PR, the description names the OS coverage it needs (Windows, Linux and macOS as the repository requires) and the result on each
