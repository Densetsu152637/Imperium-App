---
section: Added
---

- `imperium sandbox exec --backend container` runs a command in a throwaway container from an image you already have (`isolation.container_image`): nothing is pulled, the network is off unless asked, and it never falls back to the host.
