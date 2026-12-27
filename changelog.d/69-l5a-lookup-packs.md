---
section: Added
---

- `imperium lookup status|install|remove` manages the offline reference packs on the daemon's computer. Downloads come only from the addresses pinned in this build, are checked by size and SHA-256, resume after an interruption and are never started by the daemon itself; `imperium run --fetch-lookup-packs` is the flag for a headless run. No pack is published yet, so nothing is installed until one is.
