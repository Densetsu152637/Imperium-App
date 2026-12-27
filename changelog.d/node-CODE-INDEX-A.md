---
section: Added
---

- Agents have a `codeq` tool that answers where code is defined, who calls it and which tests reach it, using tree-sitter (labelled heuristic). Turn it off with `harness.code_query`. When a language server is already running for a trusted project, its complete answers are used and labelled proven; it is never started for this.
