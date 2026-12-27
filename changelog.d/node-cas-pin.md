---
section: Fixed
---

- The exact calculator's package moves from Imperium-Tools 0.3.0 to 0.5.1. A calculation started from a virtual environment no longer fails with "the worker exited with status 101": each worker starts as one process from the base interpreter, and at most two run at once under the broker.
- The calculator's macOS notes now say which layer denies what: Seatbelt denies network use, and the descriptor limit denies socket creation. The protection itself is unchanged.
