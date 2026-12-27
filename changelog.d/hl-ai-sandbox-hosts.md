---
section: Changed
---

- Headless runs, `imperium sandbox exec` and `status` now use the throwaway sandbox on macOS (Seatbelt) and Windows (AppContainer), not only on Linux. Windows commands run in `cmd`, as unsandboxed ones do; user-profile tool chains need a read grant.
