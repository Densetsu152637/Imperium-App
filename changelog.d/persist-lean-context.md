---
section: Changed
---

- On a small context window, a persistent agent whose system prompt, tools and load manifest take more than 35% of it now loads rarely used tools on demand, leaves optional references out of the manifest, and warns on its status when that is not enough. Required rules are kept.
