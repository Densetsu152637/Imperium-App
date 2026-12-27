---
section: Added
---

- Speech can run through a managed local media sidecar (`media.speech.backend = "sidecar"` with `media.sidecar.enabled`), off by default. `imperium media setup` asks before it downloads anything, and so does an agent's first speech call. `imperium media status` reports whether it is set up.
- The local speech recognition server and the media sidecar now each keep their own memory reservation; one no longer replaces the other's.
