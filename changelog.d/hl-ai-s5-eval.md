---
section: Added
---

- The evaluator for harness candidates: candidate and baseline over every case of a pinned suite, a second run with a new seed, a token ceiling, cancellation and a stored evidence record. `imperium harness candidates`, `evidence`, `suites` and `suite-import` show and pin what it works with. `imperium harness evaluate` runs one on the default model; it needs `ratio.enabled`.
- A selected harness can evaluate its session's own candidate with `meta.evaluate`; it gets held-out totals only.
