# Failure catalog: CI and build environments

Topical part of the [failure catalog](failure-catalog.md); IDs are stable and the index lives there. Entry structure: [entry template](../templates/failure-entry.md).

### FAIL-005: Shared cargo target dir reuses stale artifacts

```text
ID: FAIL-005; short title: shared cargo target dir reuses stale artifacts; status: candidate
Applies to: Rust workspaces built from several git worktrees that point CARGO_TARGET_DIR (or
  build.target-dir) at one shared directory, to save disk and rebuild time. Symptom: the first
  build in a new worktree finishes quickly and tests run old code, or a fix appears not to take
  effect, although the sources changed.
Does not apply to / invalidation conditions: each worktree keeps its own target directory
  (the default); a build tool that fingerprints file content instead of mtime.
Observed symptom and impact: the build tool decides freshness from source file mtimes against
  the stored fingerprints. A new worktree's files were written (checkout time) before the
  shared artifacts' recorded build time, so they were judged fresh and artifacts built from
  another worktree's different sources were reused.
Evidence: Imperium parallel-PR work, 2026-12-14.
Cause: confirmed for the mtime mechanism; the exact trigger (checkout older than the last
  build in the shared directory) was observed, not exhaustively reproduced.
Failed approaches and why they did not help: building again (still considered fresh); reading
  the test output for the old behaviour as a code bug.
Smallest successful correction: touch the crate sources (every Cargo.toml and src file) before
  the first build in each worktree that shares a target directory, so their mtimes are newer
  than the shared artifacts; or give each worktree its own target directory under the
  build-output rule.
Verification procedure and actual result/revision: not yet verified by a controlled repeat;
  promote after one confirmed run where touching changed the outcome.
Recurrence/evidence links; last verified date; maintainer/owner: as Evidence; 2026-12-14;
  workflow maintainer.
Supersedes / superseded by: none.
```

### FAIL-006: Self-hosted runner mutates the owner's toolchain profile

```text
ID: FAIL-006; short title: self-hosted runner mutates the owner's toolchain profile; status: verified
Applies to: a GitHub Actions self-hosted runner on a machine the owner also develops on, where
  the runner process inherits the owner's CARGO_HOME, RUSTUP_HOME, UV_CACHE_DIR and
  UV_PYTHON_INSTALL_DIR (or their default locations under the user profile). Symptom: the
  owner's installed binaries disappear, or the default Rust toolchain changes, after CI runs on
  the runner; on Windows, steps using bash run under WSL.
Does not apply to / invalidation conditions: hosted runners; a runner under its own user account
  or with its own toolchain homes set in its .env; runners for a repository that never runs
  Rust or uv jobs.
Observed symptom and impact: Swatinem/rust-cache's post-job cleanup deleted binaries in the
  owner's bin directory, and dtolnay/rust-toolchain ran rustup default, switching the owner's
  default toolchain. Both hit tools the owner used outside CI.
Evidence: Imperium CI-speed work on a self-hosted runner, 2026-12-14.
Cause: confirmed. The actions assume an ephemeral runner home and act on whatever CARGO_HOME
  and RUSTUP_HOME point to.
Failed approaches and why they did not help: restoring the deleted binaries by reinstalling
  (the next job deleted them again).
Smallest successful correction: in the runner's .env set CARGO_HOME, RUSTUP_HOME, UV_CACHE_DIR
  and UV_PYTHON_INSTALL_DIR to directories under the runner folder, restart the runner, and
  put Git Bash before WSL on PATH; route only owner-authored same-repository pull requests to
  the runner (Dependabot is same-repository), and never auto-approve fork workflow runs.
Verification procedure and actual result/revision: after the .env change, jobs ran with the
  isolated homes and the owner's bin directory and default toolchain stayed unchanged across
  runs.
Recurrence/evidence links; last verified date; maintainer/owner: as Evidence; 2026-12-14;
  workflow maintainer.
Supersedes / superseded by: none.
```

### FAIL-007: Worktree removal fails while a shell is inside it

```text
ID: FAIL-007; short title: worktree removal fails while a shell is inside it; status: verified
Source: root observation during worktree retirement, 2026-12-20.
Applies to: retiring a git worktree (git worktree remove, or deleting its directory) from an
  agent or script session whose shell, or another process, still has its current directory
  inside that worktree; most visible on Windows, where an open directory cannot be deleted.
  Symptom: "Permission denied" (or "Device or resource busy") and the worktree is left half
  removed or not removed.
Does not apply to / invalidation conditions: the removal runs from the main checkout or
  another directory outside the worktree, and no process has its directory inside it.
Observed symptom and impact: the retire step failed after a merge; retrying with force would
  have risked deleting files a live process still used.
Evidence: Imperium Doctrine worktree retirement, 2026-12-20.
Cause: confirmed. The operating system keeps a directory open while it is a process's
  current directory, so it cannot be removed.
Failed approaches and why they did not help: retrying the same command from the same shell.
Smallest successful correction: change to the main checkout (or any directory outside the
  worktree), close other shells or processes inside it, then run git worktree remove without
  force. The retire step refuses a worktree that holds its own current directory.
Verification procedure and actual result/revision: tests/retire/retire.test.mjs in the Imperium-Tools repository at v0.5.0, not in the pinned copy (the current-directory case)
  refuses with "run the retire step from outside the worktree", then retires it from outside.
Recurrence/evidence links; last verified date; maintainer/owner: as Evidence; 2026-12-20;
  workflow maintainer.
Supersedes / superseded by: none.
```
