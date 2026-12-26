---
section: Fixed
---

- Agents are told to read the bundled workflow pack's text by reference, and are given only its Node
  tools meant for agents, each as a whole command, instead of the folder of all its scripts. A file
  tool given a path in the pack's folder is still refused, without asking, and the refusal names the
  reference to load or says that the file is not served (#878).
- Workflow pack text no longer links to `workflows/*.js` scripts that only another host can run (those
  with an `export const meta` header). The link names the pack's Ratio orchestration of the same name, or says that the script cannot run
  here (#879).
