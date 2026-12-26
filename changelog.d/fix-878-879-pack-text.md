---
section: Fixed
---

- Agents are no longer pointed at the installed folder of the bundled workflow pack, which their
  file tools refuse and auto mode asks about on every command. They are told to read the pack by
  reference, and that its Node scripts are not for them to run (#878).
- Workflow pack text no longer links to `workflows/*.js` scripts that only another host can run. The
  link names the pack's Ratio orchestration of the same name, or says that the script cannot run
  here (#879).
