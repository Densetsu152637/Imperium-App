---
section: Added
---

- `dont_ask` permission mode: never asks; what `default` would ask is refused (pre-approved tools still run). Headless evaluations now run in it.
- `permissions.disable_bypass_mode` and `permissions.disable_auto_mode` turn the `full` and `auto` modes off.
- `permissions.additionalDirectories` now opens those folders to the file tools, from the next call.
- A turned-off mode is no longer listed by the desktop's mode pickers.
- An environment file that asks for `dont_ask` while your mode is `ask` now gives `plan`, so nothing runs unasked.
- `permissions.accept_edits_commands` now works: `accept_edits` runs plain `mkdir`, `touch`, `mv`, `cp`, `rm`, `rmdir` and `sed -i` substitutions inside the working folders without asking (not on Windows). Off by default; Settings, Permissions shows the switch.
- `/add-dir <folder>` and the session footer's Add folder open a folder to one session's file tools until it ends. Only you can add one; agents, bridges and harnesses are refused.
- `imperium run --allow <rule>` lets a headless run make calls you allow, inside its throwaway sandbox only.
