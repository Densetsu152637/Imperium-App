---
section: Fixed
---

- Tests: the switch that makes a test caller count as the user is set per daemon in the integration tests of `imperium-core`, so plain `cargo test`, which runs them in one process, no longer lets one test switch it for another.
