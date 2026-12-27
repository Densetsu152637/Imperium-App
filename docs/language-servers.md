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

