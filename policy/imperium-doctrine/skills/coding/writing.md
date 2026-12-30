# Writing

Role: shared. Lane: core. Load when: writing or reviewing documentation, specifications, module maps, generated references, source attribution, or reports, including standalone read-only documentation audits, requested prompt drafts and how-to handoffs.

For document production or review, use the applicable sections on [presentation handoff](document-production.md#presentation-and-pdf-handoff), [page and field verification](document-production.md#page-and-field-verification), and [held signature drafts](document-production.md#held-signature-drafts).

For handoffs to, or fitness of, an adapterless host that cannot load AGENTS.md or read the project files, use [host handoffs](host-handoffs.md).

[Documentation alignment](SKILL.md#documentation-alignment) still applies when the text describes an implementation; this file adds the rules for the writing itself.

- Name the audience and the task they will do with the text before writing; include what that task needs and leave out the rest.
- Keep one source of truth per fact: link to the owning document, generated reference or code instead of restating it, and update the owner rather than a copy.
- Run every command, code sample and configuration example you include against the current revision, or mark it unverified; copy output from the actual run.
- Check every link and anchor in the changed text with the project's link checker where one exists, else by opening each target.
- For specifications, state requirements as checkable statements, separate requirements from rationale and open questions, and give each open question an owner.
- For reports, lead with the answer, give each claim its evidence locator, and keep confirmed results apart from assumptions and work not done.

## Module maps and tours

1. Identify the audience's task, the module boundary and the source revision. Start with the actual caller or entry point. Trace a representative path through public exports, inputs, outputs and state changes. Record dependencies at the point they cross the boundary.
2. For a maintained map, use one row per module or flow. Record the entry point, public interface, data flow, dependencies and repository-relative source locators with symbols or line ranges. Record the source revision and date checked. For a refresh, hand off a receipt with the baseline and current revisions and the added, moved and removed entries. Give the baseline locator for each removed entry, the current locator for each added entry, and both locators for each move. Validate the receipt against both source inventories and check that the revised map contains no removed entry. A recent timestamp cannot substitute for this check. Review the content diff before replacing the owned map.
3. For a guided tour, turn the map into a short sequence for one audience. At each stop, open the file or directory at that revision, resolve any selection or search pattern to the intended match, and give the reader an action and observable result. Replace an ambiguous or stale anchor with a checked locator, or mark the stop unresolved.
4. For a module move, check the effective project and directory instructions at both locations in the active host. Follow [architecture scope and inputs](../architecture/SKILL.md#scope-and-inputs) for the boundary review and link the existing module context, contract and decision owners from the map. Report missing owners with the affected boundary.

For example, a maintainer tracing a docs check can start at the README's [setup section](../../README.md#setup), then open the checker module at `scripts/check-docs.mjs` and find the exported `check` function that returns findings. A stop that targets a deleted wrapper needs a new verified entry point before the tour can be handed off.

## Specifications and freshness

1. For existing behavior, select one representative scenario and a boundary or failure case. Record the setup and action, observed outcome, and source or test locator for each. Draft the requirement from this evidence. Route differences between code, tests and written intent to the decision owner as open questions.
2. In a maintained specification, declare the repository-relative implementation and test inputs, the verified commit, and the date checked. Compare those inputs with the checkout before relying on the specification. For example, a scenario about a broken local link can cite the actual checker diagnostic and its test, with a valid link as a comparison.
3. In a Git checkout, run the following read-only checks from the repository root. Substitute the recorded commit and quote each declared repository-relative file path. Resolve the commit, list the inputs present at that commit, and verify they are tracked now. Use `hash-object` without `-w` to check that Git can read each working-tree file.

```text
git rev-parse --verify <verified-revision>^{commit}
git --literal-pathspecs ls-tree -r --name-only <verified-revision> -- <inputs>
git --literal-pathspecs ls-files --error-unmatch -- <inputs>
git hash-object --no-filters -- <inputs>
git --literal-pathspecs diff --name-status <verified-revision> -- <inputs>
```

Report any changed, added, deleted, missing or untracked input with its path and evidence. A missing revision leaves freshness unverified. If the read fails, check each file individually to locate every unavailable input. Report those paths and leave freshness unverified. A sparse checkout can leave the path tracked with an empty diff even when its working-tree file is absent. Interpret the diff only for readable inputs that Git is tracking for changes. If Git is skipping changes for an input, compare its contents directly with the recorded revision or leave it unverified. Recheck the affected scenarios before updating the verification record.

## Generated references and translations

1. For a maintained reference, identify the canonical input for each section, such as a CLI's argument registry, a configuration schema or a router. Mark the derived section with its source path and revision, and use the project's existing generator or read-only comparison where available. Compare ordered keys, defaults and any documented aliases with the canonical input. If the check finds drift, report the entries and repair the owning reference within the authorized task.
2. For a translation review, pin the canonical inventory revision. Compare identifiers and availability by locale, then check current counts against the matched identifiers. List missing, duplicate or unexpected entries even when the totals agree. Check a labeled historical count against its own snapshot and record an unverifiable snapshot separately.
3. When a standalone audit finds stale output, report the precise difference and the owning section. Regenerate only when the task authorizes updates. If the project provides no generator or validator, compare the relevant inputs directly and record the limits of that check.

For example, compare the docs checker's options against its parser and the help printed by `node scripts/check-docs.mjs --help`. If an audited reference lists `--path` where the checker accepts `--paths`, report the stale option and its section and preserve the candidate during the audit. A locale listing with a duplicated command and an omitted command needs both identifiers corrected even if its displayed total matches.

## Reuse provenance

Before importing proposed external material, record the source locator and revision, what would be reused, the documented license basis for that material, and the attribution or notice it requires. Keep the evidence for these fields separate and attach it to the reuse review. If the source, applicable terms or compatibility cannot be established, hold the import and give the owner the unresolved item and locator for review. For example, a repository-wide license does not establish the terms of a separately attributed snippet whose terms are unavailable. Use [the evidence workflow](../research/SKILL.md#gather-and-assess-evidence) to record the source and its limits.

## Documentation audit and placement

1. Set the repository, revision and requested roles before inspecting paths. Consult the documented ownership and placement conventions before adding a page. If a proposed how-to duplicates an owned topic in the handbook, point to the handbook section. Use [documentation alignment](SKILL.md#documentation-alignment) for required changes within authorized implementation scope.
2. Use the project's existing map of documentation roles where one exists. For a requested role map, locate the instruction entry point, navigation, status, decision index and supporting evidence with repository-relative paths or anchors. For each role, record whether the project requires it, treats it as optional, or intentionally omits it with a rationale. Record retired paths and reasons in their existing owner. Verify that a directory role points to the intended directory and a file or anchor role resolves.
3. Run the project's read-only docs checker where available and follow the actual navigation and evidence links. For example, this repository can check the links in this guide with `node scripts/check-docs.mjs --paths skills/coding/writing.md`. Use the project's full checker for repository-wide rules. Report a required missing path or dead anchor as a mechanical finding with its locator. Record optional gaps, ambiguous ownership, and whether a decision index or evidence link supports its claim as review findings, with reasons and an owner where known. Honor intentional omissions. For example, report a missing required `decisions.md` link and leave the intended target absent during the audit. An explicitly omitted release history does not require a placeholder.
4. Return the checked revision, scope, command or manual check, findings and unverified items. When asked for an audit, leave edits and new artifacts to a separately authorized implementation scope.

## Scoped artifact revisions

Start with the user's requested correction, the original artifact bytes or exact version, and the format they expect back. Identify the source for the corrected fact. Record the causal behavior and unaffected structure the reader relies on before editing. In HTML, compare headings, images and substantive narrative alongside the changed fact and any affected behavior. Return the complete copyable HTML when requested, with the changed fact and the source locator in the handoff. Inspect the original and result through the same consumer. For behavior that should remain automatic, perform its original trigger without any extra action and compare the observed output in both versions. If the supported consumer is unavailable, report source preservation and leave behavioral preservation unverified.

For example, a retention correction from 30 to 60 days should leave the export trigger alone. A draft that makes an automatic export require a click has changed behavior and needs repair. If the original bytes cannot be opened, leave preservation unverified and identify the missing source version.

## Long-form articles

Start with the audience, purpose, length, supplied source facts and style samples. Agree on observable voice features such as imperative section openings or direct address without importing facts from the samples. Outline the article against the reader's task and build a claim-to-source list with a locator for each material factual assertion. Draft the complete article, then review its length, voice, claims and coherence. Run the exact example the article will publish when it promises working behavior, or compare it verbatim with the verified sample. Record the inputs and output alongside the locators of the source facts each claim uses. Remove, qualify or source an unsupported claim before handoff.

When asked for a reusable voice profile, group the approved representative samples by audience and format. For each trait record a sample locator, the observed wording or structural pattern, and where it applies. Mark a trait provisional when the sample gives weak support. Test it on a short draft for the intended audience and check that facts came from the article sources. A casual phrase in a customer note supplies no evidence for using it in a policy notice.

For example, an 800-word settings export article can use two samples to select direct address and action-led headings. Three verified source facts can support a defaulting example, preserved profile data and indented JSON. Claims about run time require separate evidence.

## Portable runbook drafts

Keep a supplied private runbook and the staged candidate private. Inventory its inputs, outputs, local files, accounts, connected services and implicit dependencies. List the inputs the portable version is allowed to use, dependencies removed or replaced, ordered steps, expected output, and stop conditions. Replace a local lookup with an explicit approved input when the reader can supply it. If a required private dependency cannot be removed safely, mark the affected step local-only and leave portability unverified.

Exercise the staged steps with synthetic values and record the observed output. For a private local profile that produces a handoff, substitute a supplied sample profile name and verify the complete handoff. Check that a missing required input stops the draft and that no step falls back to the private profile. Publication remains a separate decision under existing authority.

## Advisory handoffs

For a multi-step project procedure that someone else, or a later session, will carry out. A simple how-to question gets a direct answer; multi-component implementation planning, including planning-only work, stays with implementation planning; personal, business, medical, legal or financial advice stays with `doctrine:everyday-tasks`. Run none of its steps; change or send nothing.

Write ordered steps, usable without this chat, each with:

- **Inputs:** source, seen (with locator) or missing.
- **Owner:** performer, else `unassigned`; never invent a name.
- **Dependencies:** prerequisite steps.
- **Done:** an observable result.

List each open decision with its decider, your recommendation and what would change it. Put an observable stop point before every irreversible or outward step and any step missing an input or decision.

Reject the handoff if a step lacks an owner, input or done signal, a required stop is absent, or you performed a step.

## Prompt drafts

When asked to draft or improve a prompt, return the copyable prompt. State the goal, target, evidence or source to inspect, scope boundaries, output format and a user-visible success check. Keep material unknowns as labeled placeholders. Keep direct implementation requests on the implementation route.

For “fix exported settings,” a draft can read: “Fix the settings export in the settings screen. Trace the export to [authoritative settings file]. Keep other settings behavior intact. The exported file must contain the saved value for the setting after saving and exporting. Return the changed paths and the check result.” When the user asks to fix the settings export directly, open the implementation and verify the fix through the export flow.

## Presentation and PDF handoff

Identify the authorized editable source or approved content, audience, required delivery formats, expected assets and any notes or order requirements. Confirm an available authoring tool and a clean consumer path that can reopen the editable presentation and exported PDF. Record an authorized review-copy location, the input revision and whether the output must support editing after handoff.

Use the [document handoff procedure](document-production.md#presentation-and-pdf-handoff) to check speaker notes, reading order, assets and overflow after reopening both formats. Trace both to the same revision. The procedure holds delivery for lost notes or a stale or unreadable PDF.
