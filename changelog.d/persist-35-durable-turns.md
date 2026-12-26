---
section: Fixed
---

- A daemon restart in the middle of a turn no longer loses the turn: its conversation is kept on disk at every round, and after the restart the turn goes on from there. Nothing it had finished is run again; a call that had started with no saved result is told to the model as "outcome unknown, check before repeating" and is never run again automatically. A turn is taken up twice at most.
- The saved conversation is no longer written in place: it is written beside the file, flushed and renamed over it, with the content before kept as a copy. A conversation file that was cut short loads its previous good copy, and one with no good copy keeps the session from starting on an empty conversation; the unreadable file is never written over.
