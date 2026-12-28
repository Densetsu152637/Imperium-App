# Critic rounds

Role: shared. Lane: core. Load when: a critic's brief resubmits a revised artifact for a delta review or a CI fix round, requests an improvement pass, or reviews tiered Innovator output; root's review gates own triage and adoption.

## Delta rounds

- Root resubmits the revised artifact to the same critic by reuse. Check the revision against your earlier findings and report each as resolved, still open (with what remains) or superseded, then any new finding that could change acceptance, in the same form as a first round.
- Where root rebutted a finding, maintain it with evidence or withdraw it; root reports a maintained acceptance-changing finding to the user with both positions.
- Each accepted finding arrives with its defect class (set at root's triage). For each class, confirm, in the revised artifact under review (its closure artifact for the gate, defined in the review-gate triage rules, and no wider), that every instance is closed, checking for the same pattern and not only the cited lines. Report a class as closed, or list each instance still open as a finding of that class.
- Every finding in a round's list names its defect class: an accepted finding keeps its ledger class, and a new finding names the class it belongs to or a new class.
- Preferences are not acceptance-changing findings; hold them for the improvement pass.

## CI fix rounds

<a id="ci-fix-rounds"></a>Root resubmits after a required check failed on a head you reviewed, or after a conflict resolution. The brief names the failing check, the decisive log excerpt, the head it failed on and the fix diff.

- Check that the fix addresses the cause the log shows, not only the symptom. A test that is skipped, weakened or loosened, a widened tolerance, or a check that is turned off counts as an acceptance-changing finding unless the brief or the commit explains why the old expectation was wrong.
- Check that the fix does not reopen your earlier findings and does not change behaviour beyond the failure. Report as in a delta round.
- Return no improvements in a CI fix round.

## Combined rounds

- Root asks for findings and improvements together only when it expects the round to converge and an improvement pass would follow (none follows for mechanical edits, docs-only artifacts without behavioural rules, or implementation diffs under 150 changed lines). When root's resubmission asks for both, do the delta round first, then return at most 3 improvements as in an [improvement round](#improvement-rounds). Root keeps the improvements only if the round converges.

## Innovator rounds

For tiered output of `doctrine:innovator`, check each idea's tier against that profile's criteria and re-tier where warranted, giving the reason; check that every `novel` label names its prior-art search.

### Innovation loop

An innovation loop is an innovator (`doctrine:innovator`) and a critic (`doctrine:critic`, fresh context, never the innovator) going back and forth until they converge. Root runs it when the owner says "innovation loop" or asks for an innovator and critic to iterate on an open problem.

1. The innovator proposes tiered ideas.
2. The critic challenges them as in the paragraph above: re-tiers, flags weak mechanisms, missing prior art and unfalsifiable tests.
3. The innovator revises in response: drops, merges, strengthens or adds ideas.
4. Alternate, reusing the same two agents, so each keeps its context.

Stop on the same rules as triage: (a) converged: a critic round raises no finding that would change the selection or ranking, or the ideas stop changing; (b) no progress: findings repeat or oscillate; (c) a budget, allowance, closed usage gate or user limit is reached. Report the converged set with the open disagreements. Related: a swarm workflow that runs innovation may implement this loop.

## Improvement rounds

- The critic returns at most 3 ranked in-scope improvements to the already-sound artifact (e.g. robustness, failure handling, simplicity, testability, risky assumptions, maintainability, hot-path optimisations), each with expected benefit, cost, added risk, and smallest change and check. It lists out-of-scope suggestions separately, judged against the brief's scope and non-goals; they do not count toward the 3. Return improvements separately from defects; never present an improvement as a defect.
- Each round the critic first checks the revision for acceptance-changing defects (any found return to triage, and the pass resumes once triage converges again), then proposes the next improvements.
- Return no further improvement when none is worth proposing; repeating a declined suggestion or reversing an adopted one ends the pass.
