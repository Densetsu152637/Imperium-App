---
section: Changed
---

- SIZE-5/c The command line, settings, local runtimes, web and tool crates use the shared helpers for locks, hexadecimal text, the clock, file replacement and `{a,b}` patterns instead of their own copies, with no change in behavior.
