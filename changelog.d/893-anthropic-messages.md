---
section: Added
---

- An endpoint with `kind = "anthropic"` now calls Claude over Anthropic's own Messages API, where
  the reasoning effort takes effect and thinking summaries are shown. It is opt-in for now:
  `api.anthropic.com` under the default kind is used as before. Thinking is not yet sent back on
  later requests, and prompt caching is not yet used (#893).
