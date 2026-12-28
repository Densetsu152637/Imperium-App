# Language servers

The daemon starts a language server when a file is opened through `lang.open`, and only when all of
these hold: `editor.lang.enabled` is on, the server is not turned off, the project folder is
trusted, and no session of the project runs remotely or in a container. `lang.status` says which of
these stops a server.

## Which program

The built-in list is `crates/imperium-lsp/catalog/servers.json`; `editor.lang.servers.<id>.command`
and `args` replace it. Programs come from absolute `PATH` entries outside the project. On Windows
only `.exe` files are started directly. An npm server runs as the real `node` with the script its
package's `bin` names, found with npm from `<data>/lsp-work`, so a project's version pins do not
apply. No shell and no `cmd.exe` is involved.

## Limits

- The environment is built from a short list of variables: no token or daemon variable.
- Caps are `limits.lsp.*`. A server a cap stops is restarted after a short wait; the third stop in
  ten minutes pauses it and reports why.
- At most `editor.lang.max_servers` run; the least recently used makes room, and ten idle minutes
  stops one.
- The tier is the strictest of the project's open sessions, else `isolation.tier`. Tier 1 uses the
  OS sandbox and may write only the project and `<data>/lsp-cache`; where it cannot, no server
  starts. Windows runs at tier 0, and the status says so.
- A server is given no process id to watch (`processId` is null): in the sandbox the daemon's id names
  nothing, and a server that looked for it would exit. It ends with its streams and its unit.

## What a server may do

It cannot change files: edits it asks for, formatting included, come back as texts to review. It
can name only files inside the project. Messages over 16 MiB end it, and at most 1000 diagnostics
per file are kept.

## Built-in checks

`lang.check` checks a text without starting anything, so it works in an untrusted project: JSON
(comments and trailing commas only in `.jsonc`, `tsconfig*.json`, `jsconfig*.json` and `.vscode/`),
TOML, and a bundled schema for `package.json`. The schema is chosen by the file's name; a `$schema`
in the document and any outside `$ref` are never fetched. A text over 4 MiB is refused.
The bundled `package.json` schema is Imperium's own.

## Missing servers and project programs

A server that is not installed is reported with the command that installs it. Imperium does not run
it: there is no install request yet. An agent that runs a user-wide install (`npm install -g`,
`pipx install`, `uv tool install`, `go install`, `cargo install`, `rustup component add`) is asked
about every time.

A configured program inside the project starts only after `lang.approve_program` recorded the hash
shown; a changed file asks again. The answers live in the data folder's `lsp-approvals.json`, which
agents may not name.

## Build code and pauses

The project's build code is off: rust-analyzer gets no build scripts, no procedural macros and no
check on save, until `lang.set_build_code`.

Build files (`build.rs`, Cargo manifests and configuration, `rust-analyzer.toml`, `package.json`,
`tsconfig.json`, ESLint configuration, `node_modules`) are recorded when a server first starts. A
difference that is not your own save pauses the project's servers, across restarts, until
`lang.resume`. It is checked before anything is sent to a server and after an agent's command; an
agent's file tool writing one stops the servers before the write.
While build code is on, the Rust sources that run during a build count too: a procedural macro
package's, and a build script's modules beside it or under `build`.

While an agent's foreground command runs, servers that can execute project code (TypeScript, and
any with build code on) are suspended, and run again when the last such command ends and the build
files have been checked. The command starts only once the suspension is confirmed: on Linux the
unit's cgroup reports `frozen 1`, or without a delegated cgroup every process of the server is
stopped; on macOS its process group is stopped. On Windows, for a server with no unit, or with no
confirmation within 2 s, the server is stopped instead and started again afterwards. A start or
restart during a command waits for it to end. A request sent to a suspended server is answered
only after the command ends.

While a background command runs, the build files of the projects it overlaps are checked each
second and a difference pauses their servers; the servers are not stopped for it. It counts as
running until every process it left has ended.

Of `node_modules`, only the lock file, `typescript/lib` and the folders of the plugins that a
`tsconfig` names are compared: a change a command makes to those plugins' own dependencies, or to
any other package, is not seen. Neither is code in a remote runtime.

## The agents' `diagnostics` tool

A read tool in every mode (`harness.diagnostics_tool`, on by default; eval variants offer it only
with the `diagnostics_tool` flag). It returns what running servers published for open files, else
the built-in checks of the named file; it starts no server. Arguments: `path`, `disk_only` and
`limit` (100, at most 200). Messages are cut to 1 KiB and framed as data. A file appears only if
`read_file` of it would run with nobody asked for the calling agent (so tool hooks on `read_file`
also hide it). A result from a buffer with unsaved changes says `from_unsaved_buffer: true`.
Remote sessions get built-in checks only.

## In the editor

With `editor.lang.enabled` the Files editor opens each file with its server through the app's
`lang_request` command, which passes on only `lang.open`, `change`, `did_save`, `close`,
`completion` and `hover`, from the app's own page. Changes are sent after a pause of 150, 500 or
800 ms (by file size), or only on save when the user sets `lint_on = save`. Server problems replace
the built-in checks and are listed under Problems; hover and documentation Markdown keep no links,
images or attributes. Edits outside the buffer are dropped. `lang.show_document` opens a background
tab. Outside the desktop app there are no servers.

## Quick fixes and format on save

`Ctrl+.` lists the server's code actions, preferred first. The request names the problems the server
reported at the cursor or in the selection, by which it finds their fixes; after an edit there are none
until it has reported again. The open file's part of an edit changes the buffer as one undo step and writes nothing until you save. Other files open in a review dialog with
one diff each; files that configure the agent or hold secrets start unticked, and a file that changed
since the server's edit is not written. An edit is at most 50 files and 4 MiB; creating, renaming and
deleting files is not offered, and edits outside the project folder are dropped. An edit a server
asks for on its own is discarded.

`editor.lang.<language>.format_on_save` and `fix_on_save` are `off` (default), `explicit` (your
saves) or `always` (auto saves too); only your own settings count. The languages are `cpp` (C too),
`go`, `python`, `rust` and `typescript` (JavaScript too). A request that takes over 2 s is
left and the file is saved as it is, with a note. `fix_on_save` runs the server's first preferred
action and writes no other file. `lang_request` also passes on `actions`, `run_action` and `format`.

## Agents and your saves

With `harness.stale_write_check` (on by default) `write_file` is refused when the file changed since
that agent read it; `edit_file` still applies, and counts as seen only if the agent had seen the file
before. Files over 4 MiB are compared by size and modification time. The record lives in memory, per
agent: after a daemon restart, in a branched or new session and for a new subagent it starts empty,
and in a remote workspace writes behave as before. With `harness.user_edit_notes` the next turn
starts with the names of the files you saved, never their content. A rewind during a turn interrupts
it, waits up to 30 s for it to end, and only then changes files.

## Semantic highlighting (66/E14b)

`lang.semantic_tokens` takes the same file as `lang.did_save` and returns the running server's
full-document tokens, decoded against its legend: line, column and length (UTF-16, from 0), kind
and modifiers, at most 20,000. It is gated like the other `lang` methods and is one of those
`lang_request` passes on. A server that offers no tokens gives an empty list.

`editor.semantic_highlighting` is `theme` (the app's colours take tokens; an imported theme only
when it says `semanticHighlighting`), `on` or `off`. An imported theme colours a token by its
`semanticTokenColors` (`type.modifier:language`, colours only) and otherwise by its scope rules.
The app's own colours mark parameters (`--syntax-parameter`), types, keywords, strings and
comments; other tokens keep the grammar's colours. Themes imported before this version have no
semantic rules until imported again.

## Automatic typing acquisition

The TypeScript server is started with automatic typing acquisition off: it runs no npm and fetches
no `@types` packages. Install types in the project yourself.

## Tested end to end

The Linux job of the presence workflow installs rust-analyzer, TypeScript 5.9.3,
typescript-language-server 5.1.3, vscode-langservers-extracted 4.10.0 and ruff 0.17.6 on the runner
and runs `editor-lint` (`scripts/ci/presence-e2e/editor_lint.py`) on the release app: an untrusted
project runs nothing; in a trusted one a type error appears, the `diagnostics` tool returns it, a
quick fix changes only the buffer and saving formats; an agent's edit of `build.rs` pauses
rust-analyzer until *Resume*. It records, without judging, tsserver's watch flag, the watch
registrations and rust-analyzer's peak memory.
