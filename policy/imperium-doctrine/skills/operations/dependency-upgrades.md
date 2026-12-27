# Dependency upgrades

Role: shared. Lane: core. Load when: upgrading libraries, toolchains, base images or lockfiles.

Apply the [operations shared rules](SKILL.md#shared-rules).

For this procedure, run `workflow upgrade-deps`. If no runner is available or execution is not permitted, follow the steps below.

1. Run the suite on the current revision first and record preexisting failures, so the upgrade is judged against a known baseline.
2. Read the changelog and migration notes between the current and target versions before editing; list breaking changes that touch this project.
3. Upgrade one dependency (or one coupled group that must move together) per step and commit each step separately, so any step can be reverted alone.
4. Explain the lockfile diff: name every added, removed or changed transitive dependency the step pulled in. An unexplained change blocks the step.
5. Check advisories and licences for the new direct and transitive versions with the ecosystem's audit tool where one exists; report a new advisory or an incompatible licence to root before continuing.
6. The step is done only when the suite is green and matches the baseline (no new failures). Record the rollback commit for the step.
