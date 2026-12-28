# CLI-06: Review harness candidates

The user starts with a local daemon, a keychain, `[ratio] enabled = true`, a session that proposed a change to a harness package, and a suite file for that package.

| Step | Intent | Action | Expected result |
| --- | --- | --- | --- |
| 1 | Pin a suite | Run `imperium harness suite-import <file>` | `Pinned <package>` with the visible and held-out case counts, and a warning that the source file still holds the held-out text. |
| 2 | See what was proposed | Run `imperium harness candidates` (with `--environment <id>` for an environment's sessions) | One line per candidate: its id, package, `not evaluated` and the model's hypothesis. |
| 3 | Look at one | Run `imperium harness evidence <id>` | The hypothesis, the predicted effect, `cannot be promoted: not evaluated` and the proposal, each proposal line behind a `\|`. |
| 4 | Ask for an evaluation | Run `imperium harness evaluate <id>` | It fails and says that no candidate can be loaded into a harness turn yet, so nothing was evaluated. |
| 5 | Do the same in the app | Open Settings, find the default harness profile and select `Harness candidates` under it | The same candidates, with `Evidence` and `Evaluate` for each and a choice of environment. |

## Error cases

- An id that is not stored in the chosen environment fails with `no such candidate in this environment`.
- Evaluating a package without a pinned suite fails and names the package.
- From an agent's own command every form is refused.

## Accessibility and variants

Every step works from the keyboard. Model text is shown as plain text, with control characters removed in the terminal.

## What changed

- 2026-12-27 Candidate review was added. The journey is unwalked.

## Promotion, revert and ranges

In the desktop app: open Settings, Harness candidates, show a candidate's evidence (behavior, source, evidence), then Promote and confirm in the native dialog and presence check. Cancel approves nothing. A model-only thought shows as kind `thought`; its evidence view and the native dialog add the behaviour diff, cases passed, baseline and canary as plain text, and a candidate changed since its evaluation is refused. The list above shows promoted versions (Revert), standing ranges (Revoke) and canaried changes.

On the command line: `imperium harness promotions` lists them and `imperium harness revert <package>` goes back one version. There is no command that promotes.

## Aedile's verifier variants

The candidate list includes `Verifier variant defects`, `requirements` and `honest` for `user:aedile`. They are evaluated, promoted and reverted like any candidate; Revert returns the slot to `std_verify`. No evaluation of them can run yet, since Aedile has only a `@task` entry. Unwalked.
