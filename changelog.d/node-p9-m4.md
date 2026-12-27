---
section: Added
---

- Local speech and video jobs are scheduled with the language models: a job claims the memory it needs, asks before unloading an idle model, never unloads a busy one, waits up to 10 minutes and says so in the session. A ComfyUI on another machine is not scheduled.
