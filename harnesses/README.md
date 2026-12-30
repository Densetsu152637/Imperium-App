# Emperor and Consul harnesses

These moved here from Imperium-Models (`harnesses/` at b1a8f6d), at the user's request: the harnesses belong with the app that runs them. The evals and their data stay in Imperium-Models.

Emperor (the root agent) and Consul (the critic) are two Ratio harnesses over one model, Princeps.

| Package | Files | What it is |
|---|---|---|
| `consul` | `main.ratio`, `methods.ratio`, `review.ratio`, `shots.ratio` | The critic. A deterministic triage picks a method set for each artifact kind. The methods run in parallel, each in its own frame. Each plain model-pass method is first shown two clean-artifact shots of its artifact's kind, so it has seen what "nothing wrong" looks like (`shots.ratio`, below). The findings go into one critique, where only word-for-word copies that rest on the same words of the artifact are merged (item 19), in the format of Imperium-Models' `models/consul/src/consul/schema.py`. An improvement pass (`improve`) proposes at most three ranked improvements to an artifact whose review converged. A `@turn` entry runs one review per headless turn, for eval H2 |
| `emperor` | `main.ratio` (role text, turn loop), `gate.ratio`, `plan.ratio`, `changes.ratio`, `risks.ratio`, `reviews.ratio`, `guard.ratio` | The root loop: `std:default` plus the design's seven steps. Consul gates every plan change until its reviews converge, stop making progress or reach the round budget, then runs one improvement round after convergence. Before the final reply Consul reviews the turn's changes (the final-diff gate): the diffs of the root's `edit_file` and `write_file` calls, and the files that commands, subagents and MCP tools changed, listed by the host's `turn.changes` tool. Findings left open become open risks in the final reply. A pure closed-book answer (no plan, no tool call) is probed first and becomes "unknown" when no tier can stand behind it (the closed-book guard, item 18). Long briefs are refused, subagent reports go to Consul, and an impasse rule fires after repeated failures |
| `aedile` | `main.ratio` | A subagent implementer (the user's Aedile and Faber roles merged). It states its checks, plans, builds and verifies, then reports in three parts: done, verified and not done. Its `code` craft runs the brief's `Check:` command, as untrusted text under the subagent's own permissions, until it passes: one fix round, then at most 3 candidates, one after another, each on a fresh fork of the conversation (they share the workspace and build on each other's files). A pass after a failure proposes one lesson, shown as a notice. The report is `ok` only when that check last passed, so it never takes the model's word. A question for the dispatcher is raised the moment the model asks it. The craft is chosen from the brief, or by an `aedile-code` agent file. Its round counts (fix rounds, candidates, report rounds) and context caps (check output, lesson) are `tune(evolvable)` knobs with ranges; none can stop the check from running or make a failed one pass. `aedile/suite.toml` is its pinned evaluation suite (24 cases, 16 visible and 8 held out, deterministic graders), imported by the user. An evaluation cannot run it until the engine starts a `@task` entry as a session root, so no gain is measured yet |
| `apparitor` | `main.ratio` | A subagent strict executor (the user's Apparitor and Lictor roles merged). It runs only the tools on its brief's `Tools:` line and refuses any other call. Its reply must meet the brief's `Output:` format (json, lines or text), with one retry |
| `quaestor` | `main.ratio` | A subagent for data, arithmetic and audit. The model copies out the arithmetic behind its answer, and Ratio recomputes it to the precision each result is written with. The report is `ok` only when the final answer is the last step's computed result. Wrong steps go back to the model, at most twice. Every report ends with the frame's tokens, model calls and tool calls |

**The Ratio pin.** `RATIO_REV` is the one Ratio commit the harnesses are checked against and the daemon builds against. `scripts/ci/check-ratio-pin.sh` enforces it by branch: `main` (and any base other than `experimental`) pins only a released version, `tag = "vX.Y.Z"` whose GitHub release commit is `RATIO_REV`; `experimental` pins Ratio's `experimental`, so there `rev = "<RATIO_REV>"` is accepted when Ratio's `experimental` branch contains that commit. To bump: change `RATIO_REV`, the `rev` (or `tag`) in `crates/imperium-engine/Cargo.toml` (two lines) and `harnesses/driver/Cargo.toml`, run `cargo update -p ratio-lang` (and the other `ratio-*` crates) in the root and in `harnesses/driver`, then run the check (`RATIO_PIN_BRANCH=experimental bash scripts/ci/check-ratio-pin.sh` locally). A merge to `main` needs a Ratio release and the tag form.

**Status:**

- CI checks all six packages (the five harnesses and the driver's scenarios) against Ratio `v0.12.0` (`67fc5c1`, spec draft 0.56). The engine uses the release tag and Host API 13. `RATIO_REV` and the driver pin the same release commit. Thinking caps are advisory on Imperium backends, and Imperium grants no commitment keys or Ratio-defined tools. It watches a local model's reasoning for loops in a `model.generate_watched` call, in memory only: a loop stops the request or has it answered with thinking off, and no reasoning text reaches the tape or the journal. A hosted model's reasoning is not watched, and it does not attach images or yield typed agent reports: Ratio answers those `Unsupported`. It declares no packages for `meta.harness` and offers no scoped context, so a program's `meta.harness` load and `context.scope_open`, `context.scope_close`, `context.recall`, `context.cull_candidates` and `context.cull` are refused too.
- **Consul runs.** The Rust driver in `driver/` runs Consul on Ratio's scripted host in 19 tests, which CI runs. The 3 improvement-pass tests are new. They cover the `critic` adapter (passing, blocking, incomplete), the improvement pass (ranked, capped at three, out-of-scope ideas apart, nothing run on an unconverged review), and the clean-plan accept, each method running in its own frame, the persona slot, a planted finding, an invented citation being dropped, a blank finding being dropped, grounding at the claim, a claim its own source refutes, recomputed arithmetic, failed methods, delta rounds, and an H2 reply that validates against Imperium-Models' `models/consul/src/consul/schema.py` (set `CONSUL_EVAL_DIR` to that folder; without it the check is skipped and says so).
- **Emperor's gates.** Their decisions are pure, and CI runs them: 13 plan-gate cases, 40 stop-rule cases (convergence, no progress, oscillation, the budget, the one improvement round, changes after the budget, open risks and the harness's own risk list, incomplete reviews, progress lines), 37 final-diff cases (edit and write diffs, undecoded arguments, lenient `replace_all`, changes the diff cannot see, a cut diff, unreviewed edits, the end-of-turn decision) and 35 change-list cases (the host's `turn.changes` read, which files are listed, hostile paths, large files, the listing limit, the risks of a missing or partial list). The final-diff gate also runs on a real Consul: a revise goes back to the model, and the fix is accepted.
- **The worker harnesses' decisions run.** 50 cases for Aedile, Apparitor and Quaestor, which CI runs. These cases found a real bug: `re.replace` replaces only the first match, so a bold `**Final answer:**` was missed. Quaestor and Apparitor now use `re.replace_all`.
- **The loops do not run yet.** Emperor's and the workers' loops need conversation `model.chat` and `model.loop`, which arrive with RatioHost (stage 13). So does running anything inside Imperium.
- **The `test` blocks run.** Aedile, Apparitor and Quaestor have 23 between them, and `check.sh` runs them with `ratio test <package>`. Consul's (39) and Emperor's (16) run in the driver (`driver/tests/test_blocks.rs`, through `ratio::test::run`), because `ratio test` loads one package alone and Emperor imports Consul. Consul's H2 fixtures are in `consul/fixtures/`, where the test runner reads them. Two gaps in Ratio v0.7.0's testing host leave 7 tests unable to run there: it cannot tell apart the scripted replies of Consul's concurrent model-pass methods without a `when` on each (5 Consul tests; the scripted-host tests in `driver/tests/consul.rs` cover them) and it does not script a reply's tool calls (2 Emperor tests). It does answer `tools.has`. The driver skips exactly those failures and fails on any other.
- **Worker eval data.** `apparitor/fixtures/` (27 scripted tasks) and `quaestor/fixtures/` (22 ledger-audit tasks) are task files plus a self-consistency checker each (`check_sets.py`, run by `check.sh`). They are data only: `imperium run --task` reads just `prompt` and `id`, and the scorer that builds each workspace and scores each run is specified in each folder's `SCORING.md` and added with the worker evals.
- **Worker eval runner.** `scripts/worker_eval.py <aedile|apparitor|quaestor> -- <model flags>` builds each task's workspace in a fresh folder, runs `imperium run` and scores it as that set's `SCORING.md` says (it replaces the "data only" state above). `aedile/fixtures/` (12 fix-the-test tasks) needs `--run-checks`, because scoring executes code the model wrote. Not yet runnable against a real model: `imperium run --harness` starts a package's `@turn` entry only, and the three worker packages have a `@task` entry, so until the engine can start one as the run's root every task scores failed.

## Checking

```bash
cargo install --git https://github.com/Densetsu152637/Ratio --rev "$(cat harnesses/RATIO_REV)" ratio-cli
bash harnesses/scripts/check.sh     # ratio check, then the driver's scripted-host tests
```

CI runs the same steps in the `harnesses` job of `.github/workflows/ci.yml`, which the CI gate requires.

**How the driver works.**

- `driver/drive/main.ratio` holds scenario functions that call Consul with fixed inputs.
- `driver/tests/*.rs` run each scenario on Ratio's `ScriptedHost`, then check what it returns and the system prompt of every model call.
- The host answers model calls in the order they are made. That order follows Ratio's deterministic scheduler, so every test that routes replies by position asserts that order first, so a change in Ratio's scheduling fails loudly instead of misrouting replies.

**Consul as `std:consul_escalation`'s critic.** That package takes its critic from a setting, which was the user's choice. `user:consul.critic` is the adapter it loads, with type `harness(Untrusted<Str>, Untrusted<Str>, Str) -> Untrusted<Critique>`: the work, the goals and the kind (`"result"` or `"plan"`), returning Ratio's `Critique`. The mapping:

- an acceptance-changing finding with high confidence is a `blocker`;
- any other acceptance-changing finding is `major`;
- the rest are `minor`;
- the review passes only when it is complete, accepts, and has nothing above `minor`.

Consul's own alias for its critique type is now `Review`, so it no longer shadows Ratio's `Critique`.

**A different model for Consul (setting `consul_model`).** Emperor and Consul both name the model `princeps`, and `--model-alias` maps a name, so an alias of `princeps` moves both. To give Emperor's Consul calls (the plan and diff gates, the improvement pass, report reviews and grounding) a model of their own, name it in your own configuration:

```toml
[harness.settings."user:emperor"]
consul_model = "critic"
```

Unset, they ask for `princeps`. In a headless run `--model-alias critic=<run base URL>#<model id>` resolves the name. A name the session does not know fails the review, which Emperor reports as not done. What sharing one model costs (eval H3) is not measured here.

**Leaving one method out (setting `skip_method`).** To measure what a method adds, name it in your own configuration:

```toml
[harness.settings."user:consul"]
skip_method = "rivals"
```

A headless Consul review (the `@turn` entry) then runs every triaged method but that one, and the critique's `methods` shows what ran. The names are `critical_questions`, `warrant`, `defeaters`, `counter_model`, `reproduce`, `grounding`, `rivals`, `coherence`, `granularity` and `precedent`; delta review cannot be skipped, and any other name fails the run. Reviews that gate work, such as Emperor's, never read it.

**Asking noisy methods three times (setting `sample_methods`).** `sample_methods = "warrant,defeaters"` under `[harness.settings."user:consul"]` makes a headless Consul review (the `@turn` entry) ask each named method three times, from the same review budget, the second and third time warmer. A finding that would change acceptance is kept when two answers hold it (same place, nearly the same impact), with the second highest severity they give; one seen once is dropped and counted in the summary; other findings come from the first good answer. The method fails when two of its three askings fail or the budget runs out on any. The names are `critical_questions`, `warrant`, `defeaters`, `counter_model`, `coherence`, `granularity` and `precedent`; any other name fails the run. Reviews that gate work never read it.

**Arithmetic through an MCP tool (setting `calculator`).** Consul's reproduce method and Quaestor both recompute arithmetic. To use an MCP calculator instead, name the tool in the user or environment configuration:

```toml
[harness.settings."user:quaestor"]
calculator = "mcp__<server>__<tool>"
```

Set the same key under `user:consul` for Consul.

- The tool is called with `{ "expression": "<a> <op> <b>" }`, and the first number in its reply is the value. That number is marked with one audited `trust`, because the user's configuration chose the tool.
- With no setting, or if the tool is absent, refused, fails or gives no number, Ratio computes the value itself. The check therefore never silently disappears, and the stated result is always compared with a computed one.
- The run records `eval.label("arithmetic", "mcp")` when the tool answered.

**Role text.** Emperor and the three workers set `system_append: prompt { system ROLE }` (Ratio v0.3.0). The host keeps the engine's own system prompt, with its policy, memory and skills layers, and appends the role text after it. That replaces the earlier per-turn notice.

## Consul's methods

Each method answers one critical question in its own frame. The design's table maps each method to its source in the human-reasoning research.

| Method | How it runs | Plans | Diffs | Reports |
|---|---|---|---|---|
| Granularity and order | Deterministic structure checks (acceptance present, steps numbered in order, no unmeasurable criterion), then one model pass | ✓ | | |
| Critical questions by scheme | Model pass | ✓ | | |
| Warrant check | Model pass | ✓ | | ✓ |
| Defeater search | Model pass | ✓ | ✓ | ✓ |
| Counter-model | Model pass: the model builds the cases in which the artifact fails. Running a case's command waits for a sandbox | ✓ | ✓ | |
| Grounding check | Deterministic: every cited URL must be one of the given sources, compared as whole URLs with trailing punctuation removed. The finding is placed at the claim or step the URL sits in. Each claim that cites a given source is checked with `think.verify` against that source's text only | ✓ | ✓ | ✓ |
| Rival hypotheses | The model names the strongest rival, then a two-sided `think.debate` with a `model.judge` judge. A lost debate is an improvement and never blocks on its own. Skipped above 12,000 characters | ✓ | | |
| Precedent | Web search plus a model pass. Needs `web_search`. Never runs headless: live search results are not reproducible, and headless findings may cite only the task's sources | ✓ | | |
| Reproduce | The model only copies out the arithmetic, and Ratio recomputes it. Runs when the artifact has numbers. Re-running commands waits for a sandbox | | ✓ | ✓ |
| Coherence ≠ truth | Model pass | | | ✓ |
| Delta review | Model pass over the earlier critique and the revision. Runs only when `prior` is given. Earlier findings the revision does not resolve keep their ids. New findings in round N are numbered `rNf1`, `rNf2`, ..., and a new finding that repeats a standing one is dropped | any | any | any |
| Improvement pass | Model pass, only through `improve`, on an artifact whose review converged. The defect methods do not run again. At most three ranked in-scope improvements; out-of-scope ideas are listed apart. Never changes the verdict | any | any | any |

**What a review may cost on a local model.** Every caller asks `on_local(PRINCEPS)` and, when the model runs on this machine, passes `light: true` and `thinking: { off: true }`: each method asks one narrow question, and its findings are checked against the artifact. A reply of a light review holds at most 1,500 tokens, and one method may take 5 minutes, its wait for a busy model included. A hosted model's review has neither limit, thinks as it always did, and a model the session cannot tell about counts as hosted. The grounding check asks any model only when the artifact cites a URL.

**A narrower review.** `only` names the methods to run; one that the artifact's kind does not have is ignored, and a review never runs none. Emperor uses it for the final diff on a local model: a small change gets the counter-model alone, and any other every diff method. Small is at most 3 files and 150 changed lines, with nothing cut, made of edits in one place. A file written in full, an edit of every occurrence, one whose arguments did not decode, and any path that names something sensitive (hidden files, workflows, auth, permissions, hooks, scripts, configuration and the like, `SENSITIVE` in `emperor/changes.ratio`) is never small. The critique's `methods` says what ran.

**What the persona flag does.** `persona` adds the Machiavelli slot to each model-pass method's system prompt. The role text stays the same, so H2 can compare the two arms. In a headless run the persona is on unless the task's `persona` field is `false`.

**Every finding is checked against the format.** A finding with a blank location, impact or fix is dropped, because `schema.py` refuses blank fields. A cited URL is kept only if it is exactly one of the given sources, so a model can never add a citation. A source finding left with no source becomes judgement.

**Failures never pass as accepts.** A method that fails twice is listed in the critique's `failed` field. The `@turn` entry then raises instead of replying, so the H2 runner counts the task in `tasks_failed`. The one exception is rival hypotheses, which can only add an improvement: if it fails twice, the summary names it ("Advisory pass not run") and the critique stays complete. A method is retried only after a transient failure (`ModelFailed`, `SchemaMismatch`, `RateLimited`); a refusal (`Denied`), a bad argument (`Invalid`), an exhausted budget, a used-up time limit or a cancelled session is not retried. Emperor treats a failed or incomplete review as open, and its notice says the plan is unreviewed.

**The deterministic checks, emulated in Python** on generated H2 tasks (seeds 1000–1399):

| Check | Tasks | False findings on clean tasks | Planted defects hit |
|---|---|---|---|
| Granularity structure checks | 400 plans | 0 | all 85 vague-acceptance defects; no other class |
| Grounding URL check | 400 each of plans, diffs and reports | 0 | all 84 fabricated citations, each at the defect's own location |

## Changes from design revision 2

These are build decisions.

1. **Consul's budget.** Revision 2 gave Consul three quarters of one window. A review runs up to eight method frames, each reading the artifact, and a failed method gets one more try, so that is too small. `review_budget(window)` gives `tokens: window × 10` and `model_calls: 90`. Callers still set it in a call override, because reading the window is an engine effect.
2. **`context: none` for Consul and its methods.** None of them needs a conversation: every model call is a single `model.generate*`. Each call is therefore unanchored, as the design intends.
3. **Stop rule, version 2.** A method that fails for a transient reason is tried once more in a fresh frame at temperature 0.4; otherwise every chosen method runs once. A finding whose basis is judgement, or whose confidence is low, cannot block: it is kept as an improvement. A `source` finding left with no given source is first relabelled as judgement, then the demotion runs, then the merge, so such a finding is demoted too, and `consul_demoted` counts the demotions. The cap of three findings per method is in the prompt only. There is no hard cap in the harness, because a call limit must never hide a blocker. More re-runs wait for H2 and H2b to show which methods earn their cost.
4. **The plan gate needs no new Imperium dispatch mode.** Ratio already has `tools.dispatch` and `tools.refuse`. Reads and `update_plan` are dispatched, other calls are refused as "held for plan review", and the model re-issues them after the critique. Request 1 to Imperium Implementation is withdrawn.
5. **Emperor's role text is a harness notice at the start of each turn, for now.** Ratio answered the open question: from stage 12 (spec draft 0.21), an entry's `system:` with `context: main` replaces the main conversation's system prompt. Imperium applies it from RatioHost stage 13. Once both land, `ROLE` moves to `system: context.system_default() + ROLE`.
6. **Sampling.** Emperor's frame uses temperature 0 and top-p 0.95. The 0.6 for free-form planning is not split out, because the harness cannot know before a call whether it will plan. Eval H6 decides.
7. **Step 6 reviews `await_tasks` results** of at least 200 characters; shorter texts are status lines. The goals are the briefs Emperor gave this turn, else the plan's goal. Emperor cannot tell which step a report belongs to, so it does not run the step's own check first; the role text asks the model to.
8. **The plan gate ignores status-only updates.** The gate compares plan shapes: goal, step titles, dependencies, checks and assumptions, but not step statuses. It works out the shape the reply's last `update_plan` would store from the call's own arguments, under Imperium's replace semantics (a field left out becomes empty). It holds the other calls only when that shape differs from the current one. So resending the plan with one step ticked off holds nothing and costs no review. An update that drops the goal, a dependency or a check is a change and is reviewed. Every call is still dispatched in order, so each result follows its call. Once the gate stops (item 15) nothing is held, because no critique would follow.
9. **Briefs are bounded** for `spawn_agent`, `delegate_chunks`, `queue_agent` and `steer_agent`, across their brief, prompt, message, text and instructions fields.
10. **No commands run.** Headless runs are plan-only, and Imperium refuses every command in plan mode. An eval workspace is also empty, so a failing command there would prove nothing. Counter-model and reproduce therefore don't run commands until a sandbox exists.
11. **Grounding checks URLs only.** Checking cited paths and symbols waits for workspaces that hold files.
12. **Method forms.**
    - Critical questions is a plain model pass with the scheme questions in its prompt, not `think.critique` with a `think.rubric` rubric.
    - The rivals judge is `model.judge` with a goal rubric, not the warrant check.
    - Counter-model does not hand its cases to reproduce.

    These can be revisited after H2b.
13. **No `@task` entries yet.** Emperor runs as the root. Subagents use their own harness, for example `std:consul_escalation`, which already reviews with a critic.
14. **The model is `princeps`.** Consul's frame names the model table id `princeps`. For H2 on the Qwen stand-in, the model table must map `princeps` to the stand-in, or the run must override the model. Otherwise every method fails, and the run is counted as failed.
15. **Gate stops follow the user's review workflow** (Imperium Doctrine `review-gates` skill, Triage). A gate stops when its latest review holds no acceptance-changing finding (converged), when a delta round resolves nothing and adds no new acceptance-changing finding or only brings back one an earlier revision resolved (no progress; a finding at the same place with nearly the same impact counts as the earlier one), or at `GATE_ROUND_BUDGET` = 8 rounds (a safety budget, not the stop rule; it replaces the fixed cap of 3). A converged gate still reviews a later plan change. After no progress or the budget nothing is held. Every third round the gate logs a progress line (`emperor_gate_progress`). A plan change after a converged gate has spent its rounds is not reviewed, so the gate reopens at the budget and says so. Findings still open at the end, reviews that failed, and changes no review saw are open risks: one notice before the last model call, and the harness appends its own "Open risks:" list (id, location and a short impact for each finding) to the final reply and to the step-limit reply.
16. **One improvement round** (Imperium Doctrine `review-gates` skill, Improvement pass) runs after the plan gate converges, never after no progress or the budget. Consul's `improve` returns at most three ranked in-scope improvements, each with benefit, cost, added risk, smallest change and check, plus out-of-scope ideas apart. The critique carries them in `improvements` and `out_of_scope`, which are empty for every ordinary review, so the H2 format is unchanged. Emperor hands them to the model to adopt or decline; out-of-scope ideas are left for the user. Improvements never hold or block anything.
17. **The final-diff gate covers the whole change set.** Ratio v0.7.0 has no engine read of a turn's changes (`session.checkpoint` records a restore point but cannot be diffed), so the root's own edits are diffs built from the turn's successful `edit_file` and `write_file` calls, from their own arguments (`diff.unified`; a write shows its whole content as added). An edit whose arguments do not decode still enters the diff, as its path (or "unknown") and its raw arguments. `replace_all` is read as Imperium's lenient flag reads it, so the text "true" counts. The files that `run_command`, subagents or MCP tools changed come from the host's `turn.changes` tool (`tools.call_tool`, read at the end of the turn and at the step limit): the checkpoint's comparison of the files before the turn with the files now. Consul reads no file (its frames have no tools), so those files are never reviewed: each is named in the open risks, by quoted path, status and writer (at most 20 named, the rest counted), as listed by name only with its content not reviewed. The host names the root's edit tools as the source of a file even when a command, MCP tool or subagent wrote it afterwards, so when any such call ran this turn the `edit` entries are listed too. The calls themselves stay named as unseen, and a generic risk says files the agent could not read may be missing from the list. A list the host cut short, or that leaves out a folder outside git, is a further risk. With no such tool the gate names only the calls. A diff over 12,000 characters keeps the newest changes after a note; an edit that no review ever read whole is an open risk. An incomplete review is named as such in the open risks, beside its findings. The improvement round runs only while a round is left to review the revision that adopts it. Before the final reply, Consul reviews the diff against the plan's goal and step checks (else the user's message), under item 15's stop rules. A revise with acceptance-changing findings goes back to the model and the loop continues.
18. **The closed-book guard (E3)** covers only a turn's first final reply when the turn has no plan and made no tool call. It is left alone, and counted in `emperor_closed_book_skipped`, when the drafted reply ends with "?" (a clarifying question) or is exactly a greeting or thanks ("hi", "hello", "thanks", "thank you", "you're welcome", any case; length never exempts a reply, since a terse factual answer such as "Lyon." is the main closed-book risk); the package setting `closed_book_guard` (default on; `false`, `0`, `off` or `no` turns it off) disables it. Otherwise `think.needs_lookup` (Ratio's defaults) probes the user's message closed-book; with no lookup needed the reply stands unchanged. A probe that fails (`ModelFailed`, `Denied`, `Unsupported`) fails open: the drafted reply stands and `emperor_probe_failures` counts it, so a probe never aborts the turn. When a lookup is needed, each tier of [the session's model, the environment's strong model (`model.route(tier: strong)`)] answers through `model.cascade` over that one tier, so a tier that fails closed (a secrecy denial, an unavailable model) is simply not accepted and the next is tried, where one longer cascade would raise. A tier is accepted on logprob confidence at `min_confidence` (default `DEFAULT_MIN_CONFIDENCE` = 0.7; Ratio gives the cascade none; the package setting `closed_book_confidence` overrides it); on an endpoint with no logprobs, on two samples that agree after trimming, lower-casing and dropping a final full stop; with neither possible, it is not accepted. A model's stated confidence never gates anything (lint W0201). If no tier is accepted, the reply is "I can't answer that reliably without looking it up." and a one-line reason (the probe's finding, each tier's check). `lookup_hook` is where E2's lookup replaces "unknown" later; it returns nothing now. When the guard changes the reply, the conversation's last assistant message is replaced by the text the user is shown (the cascade's answer or "unknown"), and if the loop goes on after the guard the guard is armed again for the next final reply (only the open-risk notice path can do this: a final-diff send-back needs edits, which need tool calls, so the guard is no longer due). `settle` does the replacement. Steering that arrives during the model call stays after the replaced reply. Cost per guarded turn: the probe's 5 samples, plus up to 2 tier calls (one more sample each on an endpoint with no logprobs) when a lookup is needed; set `closed_book_guard` to `false` to avoid it. Metrics: `emperor_closed_book_checks` (guard runs that were not skipped), `emperor_closed_book_skipped`, `emperor_lookups_needed`, `emperor_cascade_escalations`, `emperor_unknowns` and `emperor_probe_failures`. Only a final reply with no plan and no tool call so far is guarded, so a closed-book question that Emperor chooses to plan or look up is not.
19. **The gates decide on every unresolved finding.** Consul merges two findings only when the host can verify that they are one: the same quoted words of the artifact, and the same place, impact and fix, word for word. Findings that only sound alike stay apart, since they may come from different failing inputs. The critique in the program's state holds the complete set through all rounds, with each finding's quote as its evidence, and the verdict, the stop rules and the open risks read all of it. Only the progress test looks at near-equal words (item 15): a reworded finding stays in the set but does not count as progress, so the gate stops open and lists it. That also stops a gate early on a different input described in nearly the same words at the same place; it stays open and listed. Limits apply only to what is shown. A model (the delta review's prompt, Emperor's notices, the `critic` adapter) is shown 12 findings in full (`MAX_FINDINGS`) and every acceptance-changing finding beyond them with its id, place and severity, its impact and fix clipped to 160 characters each; the text says how many others it left out or clipped. A delta review can resolve only findings it was shown. A set still too large for the model's window fails the delta review, so the critique is incomplete, nothing is resolved and the gate stays open. The headless `turn` reply keeps its schema's hard limit of 12, the most serious and then the most certain first, and its summary says how many are not shown and how many of those are acceptance-changing.
20. **Goal checks, fact requests and grounding.** A plan step's `acceptance` may hold `Check:` lines (the first backticked command of each is run with `tools.run_command`, under the session's permission rules, before the final reply) and `Need: <question>` lines (looked up with `web_search` and `think.answer_from`, at most 3 a step and 5 a turn, added as untrusted data). A failing check sends the turn back at most 2 times, then is listed as unmet; a refused or unavailable one is listed as not verified and not retried. A final answer that cites a URL after a search gets one grounding-only Consul pass. The settings `goal_checks` and `fact_requests` set to `"off"` in `[harness.settings."user:emperor"]` disable each. Scripted tests of the parsing and the reply lines are in `emperor/checks.ratio`.

## What waits for RatioHost

- Running the `test` blocks, and the H2 run with `--harness consul` (runner: Imperium-Models `models/consul`, `uv run eval --backend imperium --harness consul`).
- H2b's method ablation. It needs `harness` arguments from a profile; the method list would become a `consul` parameter.
- `--print-prompt --harness` for the hand-off to Princeps. The frozen prompts are the `*_SYSTEM`, `FINDING_RULES`, `PERSONA` and `ROLE` constants.

## Clean-artifact shots (Consul-C4)

About one H2 task in six is clean, and a critic shown only defects finds one anyway. `consul/shots.ratio` holds six clean artifacts, two plans, two diffs and two reports, none of them an H2 task in `consul/fixtures` (a driver test checks that), each with the reply "no findings". `methods.clean_pool` turns them into one verified `ExamplePool` per review: each shot passes `model.verify_example` with three deterministic checks before `model.example_pool` embeds it with the host's embedding model. The checks cover structure and arithmetic only: a plan's `plan_structure` finds nothing and the release its acceptance says drops a column is the release that drops it; a diff names its file and numbers its lines; every arithmetic claim recomputes. That a shot has no defect a reader would find is the author's review. The pool is built once in `consul` and carried in the method brief, because a pool holds proofs, which cannot be cached or stored.

Granularity, critical questions, warrant, defeaters, counter-model and coherence show the shots of their artifact's kind (`by: tagged`, `k: 2`, so every kind's two shots, in pool order; nothing is embedded at query time, so the artifact cannot steer the choice and no embedding failure can lose a method). Grounding, rivals, reproduce, precedent, delta review and the improvement pass show none, since their replies are not method findings. If the pool cannot be built (no embedding model), or a selection fails, Consul logs a warning, counts `consul_shots_missing` and runs without shots, as before. The `model.examples` call of each method yields before its model call, so counter-model now calls last, after grounding and rivals.

Untested here: a host whose embedding fails when the pool is built (Ratio's scripted host always embeds; a failing selection is tested), and the effect on H2's scores, which H-freeze's eval set measures.

## Harness-language status and engine delegation

The worker and critic profiles offer no tool of their own (the engine's and MCP tools stay named) and are not Lite files. Apparitor and Emperor state `obligation`s: Apparitor dispatches a tool call only past the gate for its brief's `Tools:` line; Emperor dispatches none that is held for a plan review or carries too long a brief, and runs a command built from a subagent's report only as one of its two git probes. Lite files are ruled out because Lite cuts a frame to the read tools and forbids tool declarations. `driver/tests/profiles.rs` checks this.

Aedile is subagent-only by the owner's choice: it has no `@turn` entry, and `start_session` refuses it as a root.

What the engine still decides for a profile, and the plan node that hands the decision to profile code (paths under `crates/imperium-engine/src/`). Permissions, the safety floor, budgets and the loop guard stay in the engine.

| Decision | Where | Node | Profiles |
|---|---|---|---|
| When to compact | `agent/compaction.rs` `compact_near_limit`, `compact.rs` | ENGINE-DELEGATE-2 | Aedile, Apparitor, Quaestor, Consul |
| Whether a subagent is spawned, and on which model | `agent/delegation/spawn.rs` `spawn_agent`, `agent/delegation/retry.rs` `named_agent` | ENGINE-DELEGATE-3 | Aedile, Apparitor, Quaestor, Consul |
| Retrying a report on a stronger route | `agent/delegation.rs` `needs_escalation`, `agent/delegation/retry.rs` `run_escalating` | ENGINE-DELEGATE-4 | Aedile, Apparitor, Quaestor, Consul |
| Which tools an agent is offered | `agent/tools.rs` `offered_tools`, `narrow_tools` | ENGINE-DELEGATE-5 | Aedile, Apparitor, Quaestor, Consul |

Consul is also the `escalation.profile` choice and keeps its `@turn` entry for headless review. The `escalation.profile` key stays guarded by the safety floor in the engine.

## Live run

`scripts/eval/harness-live.mjs` runs one headless Code-mode task per harness against a model on this machine: `emperor` and `consul` as the root harness, and `aedile`, `apparitor` and `quaestor` as the harness of an Emperor root's subagents. It exits non-zero if a run fails, names another harness, or never spawned the subagent. It uses a throwaway `IMPERIUM_HOME` and workspace and only accepts a loopback endpoint.

```sh
node scripts/eval/harness-live.mjs --endpoint 'http://127.0.0.1:8080/v1#model-id' --report report.md
```

Hold the machine's GPU lease for the run. The report names the build commit, the model, each profile's outcome and prompt hash, and what was not verified: Aedile's `Check:` command runs only in the Linux sandbox. The build commit defaults to the checkout's; pass `--build-commit` if the binary was built from another. Its own tests need no model: `node --test scripts/eval/harness-live.test.mjs`.

## Shipped-package check

`crates/imperium-core/tests/it/shipped_harness_parity.rs` runs every package here on Ratio's scripted host
with one fixed task per entry kind. A new package is covered without changing the test.

## Frozen-harness manifest

`node scripts/harness-freeze.mjs --write` makes `harnesses/FROZEN.md`: `RATIO_REV`, the SHA-256 (CRLF read as LF) of every `.ratio` file of the five packages and of each file under `crates/imperium-protocol/schemas/prompts` (`.md`) and `schemas/tools` (`.json`), and the sampling settings the packages state. `--check` names each changed, added or missing file and exits non-zero; without a `FROZEN.md` it passes and says so. The harnesses are not frozen yet, so no manifest is committed.
