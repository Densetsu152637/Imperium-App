---
section: Added
---

- An endpoint with `kind = "anthropic"` now calls Claude over Anthropic's own Messages API, where
  the reasoning effort takes effect and thinking summaries are shown. It is opt-in for now:
  `api.anthropic.com` under the default kind is used as before. Thinking blocks are
  kept in memory and sent back unchanged on later requests; requests with tools
  use prompt caching, and the cost counts cache writes and reads at their own prices (#893).
