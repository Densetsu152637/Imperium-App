# Browser site grants

The `browser_*` tools act on a site only with the user's leave.

- A site is the host (punycode, without a trailing dot or `www.`), with a non-default port.
- The question offers allow once (that tab, while it stays on the site), always, deny (nothing is saved) and never. A phone or a program can only answer this one time.
- `<data>/browser-sites.json` holds always and never. Only the daemon writes it; agents can neither read nor write it. A file that cannot be read refuses every site.
- `browser.blocked_sites` refuses a domain and its subdomains to the agent, not to the user.
- The first time, the user's own `web.allow_domains` become read-only grants: reading and navigating run, clicking and typing ask.
- A write on a page (navigate, open a tab on an address, click, drag, type, key, form value, each batch action) is judged by the version 2 auto classifier in every mode but plan, whatever `permissions.auto.classifier` says: allow runs it, block refuses it and lists it under Recently blocked, no verdict asks you (and refuses where nobody attends). It is not judged when you are asked about that very call anyway (an ungranted site, an ask rule, a hook). The classifier gets the action, the target's role and name, the typed text, the whole address and your messages. Full mode skips the site question, never a blocked or never site. A session nobody attends refuses a site without a grant.
- Redirects, popups, frames and workers are judged when they load: a site without a grant (or a refused one) is stopped before a request reaches it, and the result names the address to open with `browser_navigate`, which asks as usual. Only documents are judged; other requests are the network proxy's. Nothing is judged while the user drives. Full mode lets ungranted sites load, as of the last call.
- A worker that will not pause its requests runs unjudged (it loads no documents); a page or frame that will not is closed.
- `data:` frames make no network request, so the browser does not pause them.
