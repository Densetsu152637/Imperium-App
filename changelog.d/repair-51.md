---
section: Fixed
---

- Windows confinement opens its AppContainer profile under the same per-user lock as the script worker, so two processes starting at once no longer lose the profile's folder.
