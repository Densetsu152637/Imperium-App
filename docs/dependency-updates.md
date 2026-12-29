# Cross-repository dependency updates

[The sync workflow](../.github/workflows/sync-imperium-dependencies.yml) runs daily at 05:17 UTC. To request an earlier check, select **Actions → Sync Imperium dependencies → Run workflow** on `experimental`. Other branches cannot publish proposals. Each dependency gets its own draft pull request targeting `experimental`. Neither update merges automatically.

## Review a proposal

1. Verify the release link and commit in the PR against the upstream release. The workflow accepts a stable `vX.Y.Z` tag only when its commit descends from the current pin. An older release leaves experimental pins alone. Divergent history or a moved release during preparation stops the proposal.
2. For Ratio, inspect the engine tag, driver and Lictor revisions, all three Cargo lockfiles and `harnesses/RATIO_REV`. The generator checks the resulting sources and runs the existing Ratio pin check. If the workspaces intentionally track different revisions, reconcile them manually before automating an update.
3. For Doctrine, inspect the complete policy diff, including any bundled tools. Generation uses [pin-doctrine.sh](../scripts/pin-doctrine.sh) and the [bundle verification script](../scripts/ci/check-doctrine-pack.sh). Require explicit policy review.
4. Verify that the `security` label is present, then manually mark the draft ready. This starts full CI even when the built-in token suppresses the label event. Require the security gate and both Linux and Windows results for the latest commit before merging. Draft checks alone do not establish this coverage. The built-in token can leave workflow runs pending approval. Select **Approve workflows to run** on the PR when prompted.

### Ratio replay evidence

Ratio PRs open as drafts. A new Ratio revision invalidates [the review replay baseline](../crates/imperium-engine/tests/it/stop_review/README.md). The updater leaves the original evidence untouched. Review the cases against the new release and prepare a fresh baseline with its actual `ratio_version` and `ratio_revision`. Recheck the outcomes and their `baseline_sha256` binding. Mark the PR ready to start the full hosted checks. Require a successful fresh `stop_review` replay before merging.

### Historical Doctrine snapshot

The App once pinned Doctrine side-branch commit `2e09070d04a1d44a86f6749c51515a44e64c3062`. Its only outstanding patch landed as `551bbd935cd7d23938326cc08075eaa7bf8af503` before v0.25.1. For that exact Doctrine pin alone, the workflow accepts a published release at the v0.25.1 commit `2432e68a408e3e436311261e9894af2303ae8a54` or a descendant. Subsequent pins use ordinary ancestry checks.

## Credentials and recovery

Release preparation runs on read-only runners. A separate runner applies the patch to the Git index, checks its scope and opens a pull request without executing the proposed files. The workflow never force-pushes.

For automatic CI triggering, configure `IMPERIUM_UPDATE_TOKEN` as an Actions secret with access only to this App repository and write access to contents and pull requests. Scope the credential to the App and rotate it before expiry. Without this secret, [GitHub's built-in token](https://docs.github.com/en/actions/concepts/security/github_token) requires **Settings → Actions → General → Workflow permissions → Allow GitHub Actions to create and approve pull requests**. The workflow opens drafts and [adds the security label using pull request write permission](https://docs.github.com/en/rest/issues/labels#add-labels-to-an-issue). It never submits reviews or approvals.

If labeling or its readback fails, leave the draft open. A rerun repairs the missing label on the existing update PR without duplicating it or replacing unrelated labels. If someone already marked the PR ready, return it to draft and manually mark it ready after verifying the label.

An open proposal blocks a second proposal for the same dependency. Closing one declines that release commit. The next release can still be proposed. If publication fails after a push, correct the permission and rerun. An existing branch with different contents or a changed base requires manual inspection. The workflow will not overwrite it.

[Dependabot](../.github/dependabot.yml) continues its weekly Actions and Cargo checks. Ratio release updates use the coordinated workflow so Cargo cannot update the engine independently.

## Rollback

Close an unwanted draft. After merge, revert the complete coordinated update in a new PR, including any related replay evidence changes. Apply the `security` label and verify both Linux and Windows before merging the revert. Disable **Sync Imperium dependencies** in Actions to pause new proposals while investigating.
