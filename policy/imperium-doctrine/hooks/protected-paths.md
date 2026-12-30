# Protected paths

Role: shared. Lane: claude. Load when: adding or changing a repository's `.doctrine/protected-paths`, or a `protected-path` refusal is unclear.

A repository lists what implementers may not change, such as proof harnesses, policy tests and gate scripts, in `.doctrine/protected-paths` at its root. The hooks refuse an `Edit`, `Write`, `NotebookEdit` or `apply_patch` by an implementer subagent (`agent_type` `doctrine:implementer` or `doctrine-implementer`) that targets a listed file, with `DOCTRINE-DENY:protected-path:`. Root and every other role are not affected. An implementer reports the needed change to root.

**Shell writes are not caught.** A redirect, `sed -i`, a script or `git checkout` changes a protected file unseen, and so do MCP file writers and hard links. This stops mistakes; a CI check run from the base branch is the gate.

## The list

- UTF-8 text (Windows PowerShell 5.1 `>` writes UTF-16). One glob per line, no comments; blank lines are skipped. Paths are relative to the repository root and use `/`.
- `**` crosses folders (`src/**/proofs.rs` also matches `src/proofs.rs`), `*` and `?` stay within one name, a trailing `/` covers everything in a folder, and other characters are literal. A folder name without `/` or `/**` protects only a file of that name.
- The list protects itself. Without the file there is no guard. A list that is there but cannot be read, or is not UTF-8, refuses every implementer edit in that repository and says so.

## Matching

The repository is the nearest folder above the target that holds `.git`, so a worktree uses its own checked-out list. Before matching, relative parts are resolved against the call's `cwd`, links and junctions are followed (also for a file that does not exist yet), and on Windows the stored case, short names, substituted drives, trailing dots and stream suffixes are resolved. Case is ignored on Windows and macOS. The path as named is matched too, so a protected link cannot lead an edit out.

## Hosts

Claude Code runs the check inside `intake-gate.mjs --mode pre`; Codex inside `owner-edit-gate.mjs` for `apply_patch`. Hosts without an edit hook have the list as a written rule only. The guard sees only Claude Code implementer subagents and Codex implementer subagents' patches. A local fixer running in an Imperium session is not seen: its edits do not pass through these hooks. The check is in `scripts/hooks/lib/protected-paths.mjs`.
