---
section: Fixed
---

- Turning worker mode off or revoking a paired computer closes its pool channel at once, also while
  this computer is still reading what it reports of itself. The first report after a start takes
  seconds, and the channel stayed open until it was read.
