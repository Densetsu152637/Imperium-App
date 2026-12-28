# Language guide: Bash and POSIX shell

Role: shared. Lane: core. Load when: writing or reviewing Bash, POSIX `sh`, or zsh scripts.

## Paradigm

- Procedural orchestration with small functions, quoted paths and explicit failure handling, per the [language defaults](../conventions.md#language-defaults). Shell glues programs together; move logic heavier than a few hundred lines or with complex data into a real language.

## Conventions

- A shebang naming the shell actually required (`#!/usr/bin/env bash` or `#!/bin/sh`); POSIX syntax only in `sh` scripts.
- Follow the Google Shell Style Guide where the project has none: `snake_case` functions and locals, `UPPER_CASE` exported and constant variables, `local` in functions, a `main` function called at the end.
- Format with shfmt; lint with ShellCheck and fix or explicitly disable (with a reason) each warning.
- Errors: `set -euo pipefail` in Bash with an understanding of its gaps (`-e` is suppressed inside conditions and some substitutions); check critical commands explicitly; `trap` cleanup on `EXIT`; error messages to stderr; meaningful exit codes.
- Output: `printf` over `echo` for portable, predictable output.
- Arguments: parse with `getopts` or a `case` loop; print usage on error.

## Safety

- Quote every expansion (`"$var"`, `"$@"`, `"$(cmd)"`), because unquoted values split on spaces and expand globs.
- Never `eval` input; never build commands from untrusted strings. Use arrays for argument lists in Bash.
- Use `mktemp` for temporary files and remove them in a trap.
- Do not parse `ls` output; use globs or `find -print0` with `xargs -0` or `while IFS= read -r -d ''`.
- Use `--` before file arguments that may start with `-`.
- `cd` can fail; use `cd dir || exit`.

## Performance

- Prefer shell built-ins and parameter expansion (`${var%.*}`, `${var//a/b}`) over spawning `sed`, `cut` or `basename` in loops, because every external command forks a process.
- Prefer one `awk` program over pipelines of `grep | sed | awk | sort` stages on large inputs, and over shell loops reading line by line.
- Prefer `find ... -exec cmd {} +` or `xargs` over `-exec cmd {} \;`, because it batches arguments into fewer processes.
- Prefer `xargs -P` or GNU parallel for independent jobs, bounded by core count.
- Prefer `while IFS= read -r line` with input redirection over `for line in $(cat file)`, which loads the file and splits words.

## Workloads

- CI scripts: fail fast, print commands for debugging (`set -x` where useful, without leaking secrets), cache downloads.
- Log processing: stream with `awk` or `grep` with fixed strings (`-F`) on large files; use `LC_ALL=C` for byte-wise speed where locale rules are not needed.

## Tooling

- `shellcheck` on every script
- `shfmt -d .`
- Tests: bats-core
