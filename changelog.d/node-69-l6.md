---
section: Added
---

- The built-in reference server has its own resource cap class, `lookup` (1 GiB of memory, 4 processes, below-normal priority), set with `limits.lookup.*`. Other MCP servers keep the `mcp` class.
