---
section: Changed
---

- CI: Rust tests run with nextest in two shards, clippy is its own job, and caches are shared. A tracked `pre-push` hook (`bash scripts/install-hooks.sh`) refuses unformatted Rust. A `security` label added after a run started also requires Windows clippy, and a change to `.config/nextest.toml` counts as sensitive.
