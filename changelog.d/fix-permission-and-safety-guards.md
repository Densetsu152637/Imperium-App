---
section: Security
---

- Global and local `pip install` and `pip uninstall` (also `python -m pip`) now ask in auto mode; version 2 still judges `pip install -r <file in the folder>`.
- A consequential browser step no longer asks in an unattended session: it is refused.
- On a server, an agent's notes can no longer be written, cleared or decided on over the protocol.
- A headless run lists the calls `dont_ask` refused under `permission_requests` again.
- `done_with` now also covers recently read files.
- Settings saves the push-to-talk transcription setting again.
- A known key or token followed by a `.` (the end of a sentence, a file's extension) is now found as certain, so a pool snapshot no longer sends a file named after one.
