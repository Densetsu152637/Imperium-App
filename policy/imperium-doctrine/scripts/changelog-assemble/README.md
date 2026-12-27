# changelog-assemble

`node tools/changelog-assemble.mjs --version <x.y.z> [--root <repo>] [--dry-run]` (the script is in the plugin folder; `--root` names the project and defaults to the current folder) merges the fragments in the project's `changelog.d` into the version's section of `CHANGELOG-<x.y>.md` and deletes the fragments it consumed.

## Fragments

Each change adds one file, `changelog.d/<change-slug>.md`, and leaves the shared changelog alone, so parallel pull requests do not conflict. Use lower-case letters, digits and hyphens in the file name. The file starts with front matter holding one line, then the entry as one Markdown bullet:

```
---
section: Added
---
- What changed, in words a user understands.
```

The section is one of `Added`, `Changed`, `Fixed`, `Removed`, `Security` or `Docs`. Entries are grouped in that order, then by file name. A `README.md` in the folder documents it and is not read.

A bad fragment stops the run before anything is written, and every bad fragment is listed. Running again with no fragments changes nothing.

Exit codes: 0 assembled or nothing to assemble; 1 a bad fragment, nothing written; 2 a usage or I/O error.
