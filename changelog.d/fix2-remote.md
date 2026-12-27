---
section: Fixed
---

- Connections through the relay follow its flow control, so pairing, long histories and long prompts get through.
- Erasing or closing a handed-over session removes its conversation and project files, and a failed erase is reported and can be repeated.
- A returned session shows the turns done on the other computer, a copy on a computer that is gone can be forgotten, and continuing restored sessions as branches makes each branch once.
- A secret store that cannot be read at start no longer freezes handed-over sessions; a store inside the data folder now needs `handover.marker_file` for a hand-over.
- The token of a server saved in the desktop app is masked like other stored secrets.
