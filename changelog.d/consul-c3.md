---
section: Added
---

- `sample_methods` under `[harness.settings."user:consul"]` makes a headless Consul review ask each named
  method three times and keep a finding that would change acceptance only when two answers hold it.
  Off by default; reviews that gate work are unaffected.
