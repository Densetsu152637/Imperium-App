# Browser site grants

The `browser_*` tools act on a site only with the user's leave.

- A site is the host (punycode, without a trailing dot or `www.`), with a non-default port.
- The question offers allow once (that tab, while it stays on the site), always, deny (nothing is saved) and never. A phone or a program can only answer this one time.
- `<data>/browser-sites.json` holds always and never. Only the daemon writes it; agents can neither read nor write it. A file that cannot be read refuses every site.
- `browser.blocked_sites` refuses a domain and its subdomains to the agent, not to the user.
- The first time, the user's own `web.allow_domains` become read-only grants: reading and navigating run, clicking and typing ask.
- Writes still ask as before. Full mode skips the site question, never a blocked or never site. A session nobody attends refuses a site without a grant.
- Redirects, popups and frames are not yet judged when they load; the next tool call on such a page is.
