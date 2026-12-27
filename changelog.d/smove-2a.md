---
section: Added
---
- A server can take a conversation handed to it from another of your computers, when its operator
  turns on `handover.accept` in the configuration file and sets `handover.marker_file` (off by
  default, in builds with the `handover` feature).
  `imperium server handover list|keep|erase` settles records from the server's own shell.
  It refuses a conversation that its default model, a hosted one that has not read it, would read.
