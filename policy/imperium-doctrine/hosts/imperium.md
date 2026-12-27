# Imperium adapter

Role: shared. Lane: imperium. Load when: an Imperium root or leaf needs host controls.

## Loading

IWC 1.2 serves the pack entry, the Imperium host entry and the role files in that order. Imperium budgets one quarter of the context window for required workflow text. If a role file is suggested, use `context_load` with the manifest reference before acting on work that depends on it. The manifest and workflow tools withhold Claude-lane files and sections for every role.

An IWC 1.1 build also loads this pack. It ignores the `[hosts]` table, so it does not serve the Imperium entry and serves `CLAUDE.md` beside the pack entry instead.

## Dispatch

Root alone uses `spawn_agent` with a Doctrine brief from the Brief contents section of the dispatch skill. Keep `Role: leaf` and `Profile: <name>` in the brief. Harness role instructions have host priority. Record conflicts with a Doctrine profile so the harness can be refined.

Until the host carries the workflow manifest into Ratio turns (I5), use a native root for Doctrine work and the native column below. Use the Ratio column only when the running host supports the manifest and `context_load` in harness turns.

| Goal or profile | Native | Ratio with manifest support |
| ---- | ---- | ---- |
| Implementer or tester, code goal | `agent: "doctrine:implementer"` or `agent: "doctrine:tester"` | `harness: "aedile"`, code craft with the brief's check command |
| Critic | `agent: "doctrine:critic"`, `role: "critic"`, `critiques: <task id>` | `harness: "consul"` |
| Explorer or validator with fixed steps | `agent: "doctrine:<profile>"` | `harness: "apparitor"` with the steps and tools named |
| Analyst | `agent: "doctrine:analyst"` | `harness: "quaestor"` |
| Other profiles | `agent: "doctrine:<profile>"` | Use the native profile |

## Model and effort

Use the brief's capability tier to choose `model` and `effort`. Set `location` only when placement matters and `deadline_s` when the brief has a time limit. A host control absent from the tool schema is unavailable.

## Worktrees

For a writing leaf, request `access: "write"` and give it only its assigned worktree and writes. Root integrates the commit. Read-only briefs use read access.

## Hardware

The daemon schedules local models. Use the project hardware rules for shared test resources.

## Results

Write in the leaf’s designated session Scratch area when the host names it and can read [result pointers](../templates/subagent-result.md#pointer-hand-back). The session file reader is `read_session_file` where exposed. Otherwise return the compact result inline. A result is evidence for root's acceptance check under the dispatch skill.

## Edit lane

Use the read-only Economy scope for local work. For code edits, only a mechanical fixer under the agent pool’s Local mechanical fixer rule is eligible. An Aedile leaf needs manifest support, an eligible model and an envelope applied directly to its own session. Use the hosted implementer when any prerequisite is missing.
