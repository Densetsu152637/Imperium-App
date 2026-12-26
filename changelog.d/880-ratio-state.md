---
section: Fixed
---

- Ratio sessions no longer fill the system's credential store, which made saving their state fail with
  "Windows error code 8". They made at least one entry for each session; now two entries serve all sessions, and
  the rest is in sealed files in the data folder. Entries of older versions are moved there, and those of
  deleted sessions are removed, at the first start.
- When the credential store is full, a session says so once, in clear words, instead of after every restart.
