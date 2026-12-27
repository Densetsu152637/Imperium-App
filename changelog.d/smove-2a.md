---
section: Added
---
- A server can take a conversation handed to it from another of your computers, when its operator
  turns on `handover.accept` in the configuration file and sets `handover.marker_file` (off by
  default, in builds with the `handover` feature). The server side only: there is no command to
  start a hand-over yet.
  `imperium server handover list|keep|erase` settles records from the server's own shell.
