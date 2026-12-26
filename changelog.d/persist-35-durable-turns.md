---
section: Fixed
---

- A daemon restart in the middle of a turn no longer loses the turn: its conversation is kept on disk at every round, and after the restart the turn goes on from there. Nothing it had finished is run again; a call that had started with no saved result is told to the model as "outcome unknown, check before repeating" and is never run again automatically. A turn is taken up twice at most, and a turn that had run a program an agent wrote (`run_harness`) is not taken up by itself.
- The saved conversation is no longer written in place: it is written beside the file, flushed and renamed over it, with the content before kept as a copy. A session whose conversation file was cut short no longer starts on an empty conversation: it stays listed with the reason, and you choose to open the previous copy or to start again empty. Neither deletes a file.
