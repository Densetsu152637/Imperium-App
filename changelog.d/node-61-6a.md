---
section: Added
---

- Agents have a `move_file` tool that moves or renames a file or folder. It asks and is refused by the rules for reading and editing the source and for writing the destination, so `Edit` rules cover it. It never replaces a folder, and replaces a file only when asked to with `overwrite`.
