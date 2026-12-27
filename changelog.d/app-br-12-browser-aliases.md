---
section: Removed
---

- Removed the `browser_open` and `browser_read` tools. Use `browser_navigate` (or `browser_tab_new`)
  and `browser_get_text`; calling an old name says so. Saved rules naming them still load.
