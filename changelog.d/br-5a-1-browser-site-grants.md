---
section: Added
---

- Browser site grants: the agent's browser tools ask per site (allow once, always, deny, never), including each action of a `browser_batch`. Allow rules and "allow for the session" no longer answer for browser tools. `browser.blocked_sites` refuses sites. Your `web.allow_domains` become read-only grants once; after that it only governs `web_fetch`.
