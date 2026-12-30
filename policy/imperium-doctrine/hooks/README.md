# Imperium Doctrine hooks

Hooks in `hooks.json` run as dependency-free Node scripts. See [declaration inspection](../skills/environment-configuration/SKILL.md#inspect-hook-declarations).

**These guards are best-effort**, not a security boundary. The shell guard reads command text and cannot see aliases, scripts that run `git`, an earlier `cd`, environment tricks or commands built at run time. Every script except the git guard ([it fails closed](git-guard-limits.md)) and the [enabled worker policy](../skills/pursue/policy.md) fails open: on an error, unreadable input or unknown scope it exits 0 without output. If either cannot start, crashes or times out, Claude Code 2.1.295+ blocks the call; older versions run it. During a pack update a command is refused once: retry it. If that repeats, the owner [repairs the pack](guard-failure.md) in a terminal.

A subagent is recognised by a non-empty `agent_id` in the hook input. The main session (root) has none, so leaf-only rules never apply to it.

## Rules

Deny reasons start with `DOCTRINE-DENY:<rule>:`. Ask-level rules deny leaves and never prompt root.

| Hook | Event and matcher | Rule | Applies to |
| ---- | ----------------- | ---- | ---------- |
| `git-guard.mjs` | PreToolUse `Bash\|PowerShell` | `force-push`: `push -f`, `--force`, `--force-with-lease[=..]`, `--force-if-includes`, any `+refspec` | everyone |
| | | `mirror-push`: `push --mirror` | everyone |
| | | `no-verify`: `--no-verify` on `commit`, `merge`, `push`, `rebase`, `pull` and `am` (for `pull`, `-n` is `--no-stat` and is allowed); `commit -n` incl. combined flags (`-nm`, `-anm`) | everyone |
| | | `hooks-path`: `git -c core.hooksPath=...` | everyone |
| | | `rewrite-pushed`: `commit --amend`, `rebase` (not `--continue/--abort/--skip/--quit/--edit-todo/--show-current-patch`; a plain `git rebase [<upstream>]` that only fast-forwards is allowed, with no positional the upstream is `@{u}`), `reset --hard/--soft/--mixed/--merge/--keep <ref>` (or a `~`/`^` ref), `filter-branch`, `filter-repo` (not `--analyze`), only when `git branch -r --contains HEAD` is non-empty and the target is not a fast-forward (`git merge-base --is-ancestor HEAD <target>` fails; a git error counts as a fast-forward) | everyone |
| | | `delete-ref`: `push --delete`, `-d`, `:branch` refspec (ask-level) | leaves denied by `leaf-push` |
| | | `publish`: `npm`/`pnpm`/`yarn publish`, `cargo publish`, `twine upload`, `gh release create`, `gh release edit --draft=false`, `git push` of tags (`--tags`, `--follow-tags`, `tag <name>`, a `refs/tags/`, version-like or local-tag source) (ask-level) | leaves denied |
| | | `infra-apply`: `terraform`/`tofu` `apply`/`destroy`, `pulumi` `up`/`update`/`destroy`, `kubectl` `apply`/`delete`/`replace`/`create`/`patch`, `helm` `install`/`upgrade`/`uninstall`/`rollback`, any target (ask-level). For both rules a `--dry-run` passes, not `=none`/`false`/`0` | leaves denied |
| | | `leaf-queue`: `ledger.mjs queue` except `list` | leaves |
| | | `leaf-push`: `git push` except one feature-branch push, see [limits](git-guard-limits.md#leaf-pushes-and-pull-requests); always denied for a subagent: `git subtree push`, `git send-pack` and `git http-push` (`--force` or a `+refspec` on the last two is also `force-push`, `--mirror` is `mirror-push`), a git subcommand that is not builtin (an alias, `lfs`, `subtree`), `--exec-path=`, `git config` or `git -c` setting an alias, remote, url, include, credential or command key, and a git subcommand, global option, config write or subtree word the guard cannot read (an expansion, glob, brace list or splat) | subagents only |
| | | `leaf-pr`: `gh pr merge`, `gh pr ready`, non-draft `gh pr create` | subagents only |
| | | `intake`: `git commit` and `git push` before root intake, see [Intake gate](intake-gate.md) | root only |
| `intake-gate.mjs` | PreToolUse `Edit\|Write\|NotebookEdit` (`--mode pre`), PostToolUse `Read\|Grep` (`--mode post`) | `intake`: root edits and writes denied until it reads `workflows/root-delegation.md`, see [Intake gate](intake-gate.md); `protected-path`: [Protected paths](protected-paths.md) | root; implementers |
| `leaf-guard.mjs` | PreToolUse `Agent\|Task` | `leaf-spawn`: subagents do not spawn agents | subagents only |
| `answer-guard.mjs` | PreToolUse `mcp__imperium__respond_permission\|mcp__imperium__answer_questions` | `root-answers`, see [Answer guard](answer-guard.md) | subagents only |
| `result-gate.mjs` | PreToolUse `SubagentHandback`, `SubagentStop` | `result-gate`: a workflow leaf hands back a pointer line to a valid result file in the [report inbox](report-inbox.md), or an inline report ending with a valid `doctrine-result/1` block after at most 1,200 characters of prose | workflow leaves only |
| `plan-guard.mjs` | Inside `git-guard.mjs` (also matched on `Monitor`) and `intake-gate.mjs --mode pre` (also matched on MCP file writers), Claude Code only; no process of its own | `plan-root`: the plan tool with `--as root` or `--branch-copy`; `plan-files`: a write inside a live plan; `plan-unreadable`: nothing readable to check, or the check failed. Inactive until a live plan exists ([plan tool](../guides/plan-tool.md#live-plan)) | subagents only |
| `skill-guard.mjs` | PreToolUse `Skill` | `root-only-skill`: a doctrine skill whose `SKILL.md` role-gate line says `Role: root`, see [Skill guard](#skill-guard) | subagents only, critic included |
| `subagent-start.mjs` | SubagentStart `^doctrine:` | none: injects the leaf entrance, see [Leaf start](#leaf-start) | Doctrine plugin agents |
| `lesson-capture.mjs` | PostToolUse `SubagentHandback` | none: appends the block's `lessons` (via a pointer's file) to the candidates file | subagents |
| `prompt-reminder.mjs` | UserPromptSubmit | none: [request queue](request-queue.md), [intake](intake-gate.md) rule, newer-install note, [status](request-queue.md#status-on-request) on ask | main session |
| `session-start.mjs` | SessionStart `startup\|resume\|clear\|compact\|fork` | none: injects the personality (root only), the [work ledger](../scripts/README.md#ledger) summary, the root workflow, an instructions note and a skills index, see [Session start loader](#session-start-loader) | main session |
| `pre-compact.mjs` | PreCompact `manual\|auto` | none: prints compaction instructions, see [Context flush and output trim](#context-flush-and-output-trim) | main session and subagents |
| `output-trim.mjs` | PostToolUse(Failure),PermissionDenied `Bash\|PowerShell` | none: [build folder](git-guard-limits.md#build-folder-record), [trims](#context-flush-and-output-trim) | all |
| `pursue-policy.mjs` | PreToolUse `Agent\|Task\|Workflow\|SendMessage` and Imperium start and send | [model reason](model-reason.md), [Pursue](../skills/pursue/policy.md), [writer cap](owner-overrides.md) | workers |
| `context-hint.mjs` | PreToolUse reads | none: large-read, `/tmp` and marker hints, never a refusal ([context output](../guides/context-output.md)) | all |
| `context-output.mjs` | PostToolUse filesystem MCP reads | none: excerpts large results | all |
| `request-queue.mjs`, [`plan-review.mjs`](plan-review.md) | Stop | [request queue](request-queue.md): no owner request without a state | main session |
| `writer-cap.mjs` | SubagentStart, PermissionDenied, PostToolUse | [writer cap](owner-overrides.md) slots | worker dispatches |
| `pursue-ci.mjs` | PostToolUse `Bash\|PowerShell` | none: classifies fetched CI logs by [signature](pursue.md) | root |

Limits: [allowed on purpose](git-guard-limits.md#allowed-on-purpose), [command text handling](git-guard-limits.md#command-text-handling).

## Result gate and lessons

- Workflow leaves are the Doctrine plugin agents (hook input `agent_type` `doctrine:<profile>`) and the subagents whose first prompt starts with `Role: leaf;` (read from `agent_transcript_path`, else `<transcript dir>/<session_id>/subagents/agent-<agent_id>.jsonl`). Other subagents are not gated.
- The schema is `${CLAUDE_PLUGIN_ROOT}/templates/subagent-result.schema.json` (override: `DOCTRINE_RESULT_SCHEMA`); without it only a `doctrine-result/1` block's presence is checked.
- Pointer hand-backs and result files: [Claude Code results](../hosts/claude-code.md#results).
- Prose cap: text outside the block (fences excluded, trimmed) holds at most 1,200 characters in an inline report (`PROSE_CAP_CHARS` in `scripts/hooks/lib/result-block.mjs`), 6,000 in a result file; over it fails like an invalid block, even without the schema. On the fallback path a valid block's lessons are captured even when only the cap failed.
- Primary path, inline report: an invalid one is denied once per agent with the error list, then allowed; a valid one is saved to the inbox and denied once with the pointer to resend. Fallback path: `SubagentStop` blocks at most once (and never when `stop_hook_active` is true) when no handback was recorded. Misses go to `${CLAUDE_PLUGIN_DATA}/gate-misses.jsonl`, per-agent counters to `${CLAUDE_PLUGIN_DATA}/state/`.
- Lessons go to `${CLAUDE_PLUGIN_DATA}/lesson-candidates.jsonl`, one line per lesson: `{ts, session_id, agent_id, task_id, cwd, trigger, lesson, evidence}`, deduplicated by `agent_id` + `task_id`.

## Session start loader

`hooks.json` runs `session-start.mjs` once per part in priority order: `persona`, `ledger`, `workflow`, `instructions`, `skills`. Each output stays under 9,500 characters, within the host's 10,000-character cap. An oversized part becomes a file pointer. The combined output fits `TOTAL_BUDGET`, 21,700 characters, with later parts shrinking first. No combined host cap is known. All five parts run for the main session. Subagents (`agent_id` present) get none.

- **workflow:** injects a directive and full `workflows/AGENTS.root.md`. Before work, it names the intake owners in the owner index, including `root-delegation.md`. On compact, resume and fork it says context resumed, summaries are pointers and to follow `doctrine:recovery`. It applies in every working and added directory and says intake comes before a host-demanded first call. It deletes the [intake marker](intake-gate.md) on compact, clear and resume. Relative links resolve from the folder containing each source file, including `workflows/AGENTS.root.md`. Each full output names the install path at most once.
- **instructions:** pointer-only because the host loads `CLAUDE.md`; resume skips duplicate entries. Startup is silent when the user's file reaches the workflow through up to five `@` imports. Otherwise it points to workflow `CLAUDE.md` and `AGENTS.md`. Clear, compact, resume and fork add a note under 600 characters that context changed and the user's file and imports govern. If that file is absent or does not reach the workflow, the note includes both pointers. Imports from a different checkout do not count.
- **Import semantics:** fenced and inline code imports do not count. A standalone import or path-like `@token` at line start or after whitespace does. Path-like tokens contain a slash, end in a file extension, or start with a drive letter, `~/` or `./`. Paths are normalized and matched case-insensitively. Trailing punctuation is ignored. Emails and ordinary mentions do not count. Each file is read once. Unreadable imports are ignored.
- **persona:** see [Personality selection](#personality-selection), then the lesson-candidates path, the number waiting and the session's [report inbox](report-inbox.md) with its rollup command.
- **skills:** sorted one-line `doctrine:<name>: <description>` entries from plugin `SKILL.md` frontmatter under a root-only header. Over budget, least-used skills show only by name so triggers remain visible. Simple quoted descriptions drop trailing comments and collapse whitespace. Missing, unclosed or block-scalar descriptions show the name only. Files without frontmatter are skipped. Over the cap, this part points to the `SKILL.md` files.
- **Workflow root:** `workflowDir` (`CLAUDE_PLUGIN_OPTION_WORKFLOWDIR`) selects a local checkout instead of the installed plugin. Personality files still come from the plugin root. If its root workflow is unreadable, the workflow part names the path and the persona part still runs.
- **Merge evidence:** the persona part states the [merge_evidence](../skills/git-publication/SKILL.md#merge-evidence) user's value only (plugin option env `CLAUDE_PLUGIN_OPTION_MERGE_EVIDENCE` and `local-paths/overrides.md`); project lines are resolved per pull request repository by `local-proof.mjs setting`.
- **Ownership:** this plugin owns session-start loading, including `CLAUDE.md` pointers after clear, compact, resume and fork. No other plugin should inject the workflow or `CLAUDE.md`.

[Owner override hooks](owner-overrides.md) enforce opted-in root edit and writer limits.

## Leaf start

`subagent-start.mjs` runs on SubagentStart for agent types matching `^doctrine:` (the plugin agents, `doctrine:<profile>`; the script checks the same pattern again). It returns `hookSpecificOutput.additionalContext`: the inbox path, the result form to copy, compacted leaf workflow and available [Leaf controls](../hosts/claude-code.md#leaf) from `workflowDir` or the installed plugin. Older checkouts supply the entrance alone. The agent's own body is its profile, so no bootstrap reads are needed. The part stays under 9,500 characters (`MAX_CHARS`); an oversized entrance becomes a pointer to the file, an unreadable one an instruction to read it. Other subagents get nothing. The host injects the context again only when the subagent's context no longer holds the earlier copy (after auto-compaction).

## Skill guard

`skill-guard.mjs` enforces DG6 for the Skill tool: a doctrine skill whose `SKILL.md` role-gate line (the first `Role:` line after the frontmatter) says `Role: root` is root-only, whole, for every subagent, the critic included. It reads the skill name from `tool_input.skill` (the field the host sends; `command` and `name` are read as fallbacks), matches `doctrine:<name>` and a bare `<name>` against the plugin's `skills/*/SKILL.md` (by directory and frontmatter name), and never matches another plugin's `<plugin>:<name>`. Shared text leaves and critics need lives in `Role: shared` files (`skills/recovery/stalls.md`, `skills/review-gates/critic-rounds.md`), which they read as files. It fails open, never closed: on a missing skill name or an unreadable or empty skills index it allows the call and appends `{ts, hook, session_id, agent_id, reason}` to `${CLAUDE_PLUGIN_DATA}/hook-errors.jsonl`. Repeats raise `count` and `last_ts`. Not guarded: typing `/skillname` (the host bypasses PreToolUse for it, root only in practice) and `Read` of root-role files (allowed as review data).

## Context flush and output trim

`/doctrine:flush` writes a per-session context ledger; `pre-compact.mjs` feeds it to `/compact` as focus instructions; `output-trim.mjs` trims oversized Bash and PowerShell output. Details: [context flush and output trim](context-flush.md).

Eligible large text results can also be indexed in the local session scope. The Codex and Claude Code host coverage, limits, lookup commands, opt-out settings, and evidence caveats are documented in [Large tool output and evidence lookup](../guides/context-output.md).

## Personality selection

`session-start.mjs` reads the plugin option `personality` (env `CLAUDE_PLUGIN_OPTION_PERSONALITY`), else the first line of `${CLAUDE_PLUGIN_DATA}/personality.txt`. A selection is valid only if it matches `^[a-z0-9_]+\.md$`, is not `voice.md` or `catalogue.md`, and exists in `personalities/`. Renamed files are aliased in `lib/personality-aliases.mjs`. Without one only the candidates and inbox notes are injected.

## Debugging and tests

- `DOCTRINE_HOOK_TRACE=1` appends one line per hook decision to `${CLAUDE_PLUGIN_DATA}/hook-trace.jsonl`; the skill guard logs its fail-open cases to `hook-errors.jsonl` there regardless.
- `node --test tests/hooks` runs the fixtures; `node tests/pursue/index.js` runs the [pursue](pursue.md) replays.
