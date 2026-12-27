# Maintainability guide

Role: shared. Lane: core. Load when: creating files or modules, adding substantial code, or reviewing code for size, splitting and change hygiene.

Load under the [coding standards loading rule](SKILL.md#apply-these-rules). This guide sets checkable limits, splitting and change-hygiene rules and the review classification; the [design and readability guide](design.md) holds the decoupling, dispatch, readability and documentation rules, and [function and class structure](patterns/structure.md) holds the design rules both build on. Project configuration (lint thresholds, layout conventions) wins over these numbers; a surrounding file's size or style is not a project convention.

## Limits

Counts are physical lines of non-test source, including comments and blank lines, so anyone can check them with `wc -l`. A soft limit means "split unless there is a reason not to"; a review trigger means the reviewer asks for the split, and [Review](#review) says when that blocks acceptance.

| Unit | Soft limit | Review trigger |
| ---- | ---------- | -------------- |
| File or module | 400 lines | 800 lines |
| Function or method body | 50 lines | 100 lines |
| Nesting depth inside a function | 3 levels | 4 levels |
| Cyclomatic complexity of a function | 10 | 15 |
| Parameters of a function | 4 | 6 |
| Arms of one `match` or `switch` dispatch | none | about 10 ([large dispatch](#large-dispatch)) |

- Rationale: a 400-line file still fits a reader's working memory and one review sitting; past 800 lines a file almost always holds several responsibilities. 50 lines is about one screen, and complexity 10 is McCabe's original threshold, which most linters offer as a rule (`complexity` in ESLint, `C901` in Ruff, `gocognit` in golangci-lint, `clippy::cognitive_complexity` in Rust).
- Exempt kinds, the only exceptions to the file and function limits for non-test code: generated code, large data tables, and a single cohesive state machine (such as a parser whose states read best together) with a written justification in its file header.
- Test files and inline test modules (Rust `#[cfg(test)] mod tests`, Python doctests, and similar) do not count toward the limits; when a count with inline tests is near a limit, judge it with them excluded. Each test still follows the function limits apart from inline fixture data.
- Numbers are triggers, not targets: never split a cohesive unit or merge unrelated ones to hit a count ([function structure](patterns/structure.md#function-structure)).

### Large dispatch

A large `match` or `switch` dispatch is a design smell in its own right, not only a length issue. It is a review trigger, even inside a function under 100 lines, when any of these holds:

- it has about 10 or more arms;
- its arms hold logic rather than a one-line delegation or a value;
- the same match on a type or kind is repeated in several places.

Fix it as the [large dispatch fix](design.md#large-dispatch-fix) describes.

Legitimate exceptions:

- An exhaustive match on a closed sum type where each arm is a one-line delegation or a pure value mapping (such as a Rust enum, where exhaustiveness checking is the point).
- A parser, lexer or state machine, with a written justification.
- A hosted-loader switch: in a host whose loader refuses `$` unless it is passed a named function declaration, as hooks modules of some hosts do ([hosted-loader exception](design.md#hosted-loader-exception)), a `switch` of one-line delegations to named function declarations, with no logic in any arm. Review does not flag it.

## Splitting files and modules

Split by what changes together, not by line count alone. Pick the first cut that applies:

1. **Responsibility or reason to change**: each file answers to one stakeholder, feature or concern (parsing, persistence, presentation, policy).
2. **Pure logic versus I/O adapters**: keep business rules, calculations and transformations in modules with no file, network, clock or database access; put adapters for those at the edge ([functional core, imperative shell](patterns/functional.md#functional-core-imperative-shell)).
3. **Types and models versus behaviour**: shared data types, schemas and error types go in their own module when several modules use them; behaviour that belongs to one type stays with it.
4. **Per feature**: group a feature's types, logic and adapters together (`orders/`, `billing/`) rather than program-wide `models/` and `services/` directories.
5. **Tests**: put tests where the language expects them (beside the code or in `tests/`); never keep tests inside a production file just to avoid a new file, except where the language idiom puts unit tests there (Rust `#[cfg(test)] mod tests`).

A split keeps the public API stable: callers import the same names from the same place, and internals move behind it. Language idioms (check the [language guide](languages/README.md) for the rest):

- **Rust**: a file is a module; turn `foo.rs` into `foo.rs` plus a `foo/` directory of submodules (or `foo/mod.rs` where the project uses that style), keep items `pub(crate)` or private, and re-export the public surface with `pub use`.
- **Go**: the package is the unit; split a large file into several files of the same package by responsibility, and move a separable concern into its own package (under `internal/` when private).
- **Python**: turn `foo.py` into a `foo/` package whose `__init__.py` re-exports the public names (with `__all__`) and does no work at import time.
- **TypeScript and JavaScript**: one module per responsibility with named exports; use an `index.ts` barrel only at a package's public boundary, because internal barrels hide cycles and defeat tree-shaking.
- **Java, C#, Kotlin**: one top-level type per file; group by feature package or namespace; use package-private or `internal` for helpers.

## Change hygiene

- A new responsibility goes in a new file or module, not at the bottom of an existing one.
- Keep new and grown files under the soft limit where the code allows, and never push a file past the review trigger.
- A change that touches a file over the review trigger brings that file under the trigger in the same pull request, whatever the size of the edit; past oversights are not grandfathered, and only the exempt kinds are excused. Plan the split before the behaviour change, split by responsibility ([splitting files and modules](#splitting-files-and-modules)), and keep the public API stable, re-exporting from the original module path where callers import it.
- The same applies to functions: a change that touches a function over the function review trigger extracts it into named helpers until it is under the trigger, in the same pull request.
- Put the split in its own commit before the behaviour change, so the move is reviewed apart from the behaviour. When another open pull request also changes that file, coordinate with its owner: land the split first in its own pull request, then rebase the behaviour change onto it.
- Restyling stays out of scope: working code is not rewritten to another style or paradigm unless the task touches it materially ([language defaults](conventions.md#language-defaults)). Splitting a touched file over the review trigger is not restyling; it is required. A file over the soft limit but under the trigger is split only when the split serves the task or in a refactor task; otherwise record it for the refactor backlog.

## Review

- Acceptance-changing defects (rules for the last five items are in the [design and readability guide](design.md)):
  - a new file over the file review trigger (800 lines);
  - a change that pushes a file past 800 lines;
  - a change that touches a file already over 800 lines and leaves it over 800, unless it is an exempt kind with its written justification;
  - a new function over the function review trigger (100 lines), or a touched function left over it, unless it is an exempt kind;
  - a new or touched `match` or `switch` that crosses a [large dispatch](#large-dispatch) threshold, whatever the function's length, unless it is a legitimate exception there;
  - a new cyclic dependency;
  - a new god object or module (several unrelated responsibilities);
  - an interface that leaks implementation types or forces callers to depend on concrete internals;
  - a new or touched public item without a doc comment, or a new or touched exempt long function or state machine without block comments.
- Improvement-pass findings, never acceptance-changing on size alone: soft-limit crossings in new or touched code (a file between 400 and 800 lines, a function between 50 and 100 lines). Naming, inline comment and duplication points are improvements too unless they hide a defect.
- Oversized or coupled code in files the change does not touch goes to the refactor backlog, never into the change's acceptance.
- Each finding names the file and line count or the cycle path, and the smallest split that fixes it.

### Measuring

List tracked non-test files over the soft limit (POSIX shell; adjust the exclusions to the project's layout):

```sh
skip='(^|/)(tests?|__tests__|testdata|fixtures|vendor|third_party|generated)/|([._-](test|spec)\.|_test\.go$)|\.(lock|json|md|svg|snap|min\.js)$'
git ls-files | grep -Ev "$skip" | while IFS= read -r f; do
  n=$(wc -l < "$f"); [ "$n" -gt 400 ] && echo "$n $f"
done | sort -rn
```

Enforce [doc comments](design.md#readability) with a linter where available: `#![warn(missing_docs)]` with Clippy's `missing_errors_doc` and `missing_panics_doc` (Rust), `eslint-plugin-jsdoc` on exported APIs (TypeScript), Ruff's `D` rules (Python), revive's `exported` rule (Go).

List files this branch added or changed that are over the soft limit, with old and new counts (`skip` as above; set `BASE` to the pull request's base branch, such as the parent feature branch of a stacked branch; a renamed file shows an old count of 0); a new count over 800 is acceptance-changing under [Review](#review) unless the file is an exempt kind:

```sh
if ! base=$(git merge-base "${BASE:-origin/main}" HEAD); then
  echo "no merge base with ${BASE:-origin/main}; set BASE to the pull request's base branch" >&2
else
  git diff --name-only --diff-filter=AMR "$base" | grep -Ev "$skip" | while IFS= read -r f; do
    new=$(wc -l < "$f"); old=$(git show "$base:$f" 2>/dev/null | wc -l)
    [ "$new" -gt 400 ] && echo "$old -> $new $f"
  done
fi
```
