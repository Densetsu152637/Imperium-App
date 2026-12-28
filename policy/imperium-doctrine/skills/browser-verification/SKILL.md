---
name: browser-verification
description: "Use when verifying a website or interactive app through real user journeys: states, viewports, accessibility, UX review, console/network evidence, verdicts."
---

# Agent Instructions: Browser and Interactive Verification Workflow

Role: shared. Lane: core. Load when: the task verifies a website or interactive application through user journeys.

## Scope and inputs

Use this workflow to verify websites or interactive applications through actual user journeys. It owns behavioral inspection; [vision](../media-analysis/vision.md) owns visual inspection and [audio](../media-analysis/audio.md) owns listening checks. Load relevant browser/computer-use skills and use supported host controls.

Assigned testers use the [navigator profile](../../profiles/AGENTS.navigator.md).

- Identify the target URL/application, build/revision, environment, user role, starting state, device/viewport, required journeys, and expected outcomes.
- Establish service readiness under [shared validation](../../guides/validation.md#shared-validation-rules). Use assigned accounts, fixtures, and isolated sessions where available; define ownership and cleanup for state created by checks under [Git resource isolation](../worktrees/SKILL.md#parallel-work-and-worktrees).
- Identify steps with external effects (sending, purchasing, publishing, changing shared records). Execute them only within existing authorization and assigned resources; use a sandbox where available and report untested live behavior.
- Default authenticated or mutating journeys to staging or preview with authorized seeded test identities. Run a production mutation only if existing authorization covers the specific action and the production environment. Production login requires separate authorization and an authorized test identity. Reuse an existing approval that covers the same action and environment. If authorization or an assigned test identity is missing, leave the affected step untested and report the missing coverage.

## Journey verification

1. Start from a known state, observe the interface before choosing controls, and record actions and decisive state transitions so the journey is reproducible.
2. Check the result at the level the criterion requires: rendered state, navigation, state after reload/reopening, and server/API effects when accessible. A click, successful request, or screenshot alone does not establish the outcome.
3. Cover relevant empty, loading, error, retry, cancellation, invalid-input, and permission states, plus stale responses and repeated actions for asynchronous behavior.
4. When accessibility is in scope, exercise keyboard operation, focus movement, and labels. Report actual device/browser/viewport coverage rather than generalizing from one.
5. Use network, console, accessibility-tree, and application evidence to resolve ambiguity when supported. Redact sensitive data under [environment configuration](../environment-configuration/SKILL.md#configuration-output); inaccessible internals remain unverified.

## UX review

Written journeys (`docs/journeys/`) are the default script: walk them step by step under [user journeys](../user-journeys/walkthrough.md), with per-step verdicts and UX findings.

Run `workflow walk-journeys` (script: [walk-journeys](../../workflows/walk-journeys.js)) to walk the touched journeys: one navigator per journey and a critic only on its failing and friction steps. If no runner or not permitted, follow the steps here by hand.

Apply when the assignment asks for usability, accessibility or localization review beyond functional journeys. Judge visual and interaction design, states, modes and screenshot coverage against [UI design](../coding/ui-design.md).

- Rubric: for each journey, rate task completion, number of steps, clarity of labels and feedback, error recovery and consistency, each with a short evidence note; report ratings, not taste.
- Accessibility: run an automated scan (axe or the browser's audit) on each reviewed page, then complete the journey by keyboard alone, recording focus order, visible focus, traps and unlabeled controls. A clean scan does not establish accessibility.
- Localization: where a pseudo-locale or expanded test locale exists, repeat key journeys in it and report truncation, overlap, untranslated strings and mirrored-layout faults. Moving strings into resources is a coding task ([coding conventions](../coding/conventions.md)).

## Findings and recheck

- Return a verdict per journey/criterion with target revision, starting state, steps, expected/actual outcome, evidence locators, and browser/device details. Separate functional defects from visual findings and environment/tool failures.
- Route repairs through root to the assigned editor. Recheck the stable repaired revision and dependent journeys under [shared validation](../../guides/validation.md#shared-validation-rules); use [coordination recovery](../recovery/stalls.md#stalls-and-recovery) for retries.
- If only static output or screenshots are accessible, complete those checks with the appropriate domain workflow and leave interactive behavior unverified. Clean up authorized task-created state using the applicable resource owner.
