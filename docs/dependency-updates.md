# Cross-repository dependency updates

[The sync workflow](../.github/workflows/sync-imperium-dependencies.yml) runs daily at 05:17 UTC. To request an earlier check, select **Actions → Sync Imperium dependencies → Run workflow** on `experimental`. Other branches cannot publish proposals. Each dependency gets its own pull request targeting `experimental`. Neither update merges automatically.

## Review a proposal

1. Verify the release link and commit in the PR against the upstream release. The workflow accepts a stable `vX.Y.Z` tag only when its commit descends from the current pin. An older release leaves experimental pins alone. Divergent history or a moved release during preparation stops the proposal.
2. For Ratio, inspect the engine tag, driver and Lictor revisions, all three Cargo lockfiles and `harnesses/RATIO_REV`. The generator checks the resulting sources and runs the existing Ratio pin check. If the workspaces intentionally track different revisions, reconcile them manually before automating an update.
3. For Doctrine, inspect the complete policy diff, including any bundled tools. Generation uses [pin-doctrine.sh](../scripts/pin-doctrine.sh) and the [bundle verification script](../scripts/ci/check-doctrine-pack.sh). Require explicit policy review.
4. Check the hosted results before merging. The built-in token can leave workflow runs pending approval. Select **Approve workflows to run** on the PR when prompted.

## Credentials and recovery

Release preparation runs on read-only runners. A separate runner applies the patch to the Git index, checks its scope and opens a pull request without executing the proposed files. The workflow never force-pushes.

For automatic CI triggering, configure `IMPERIUM_UPDATE_TOKEN` as an Actions secret with access only to this App repository and write access to contents and pull requests. Scope the credential to the App and rotate it before expiry. Without this secret, [GitHub's built-in token](https://docs.github.com/en/actions/concepts/security/github_token) requires **Settings → Actions → General → Workflow permissions → Allow GitHub Actions to create and approve pull requests**. The workflow creates PRs only. It never submits reviews or approvals.

An open proposal blocks a second proposal for the same dependency. Closing one declines that release commit. The next release can still be proposed. If publication fails after a push, correct the permission and rerun. An existing branch with different contents or a changed base requires manual inspection. The workflow will not overwrite it.

[Dependabot](../.github/dependabot.yml) continues its weekly Actions and Cargo checks. Ratio release updates use the coordinated workflow so Cargo cannot update the engine independently.
