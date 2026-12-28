# WEB-01: Web tools, search providers and the browser tools (Settings -> Web and search)

Persona: user giving agents web access on their terms.
Goal: turn web tools on, choose and key a search provider (with fallbacks), set fetch, robots and cache rules, and set up the browser tools.
Entry state: defaults; a SearXNG instance or a throwaway search API key (never a real production key in a recorded walk).
Preconditions: F-DEV; desktop dev build for user-only keys (all `web.*` are user-only); Chrome/Chromium installed for the browser rows.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Web and search" (GitHub is a section of its own) | The "Local search" card, "Web tools", "Web search provider", "Search fallback providers", "Browser tools" and a closed "Advanced" group; on a new install no key, address or token field |
| 2 | Web tools | Toggle "Web tools" | Off: agents get no web_fetch/web_search tools in new sessions |
| 3 | Choose a provider | Select "Web search provider" (none, local, searxng, brave, tavily, kagi, exa; local is the default and needs no URL or key, see WEB-03) | Only that provider's row appears: "SearXNG URL", "Brave Search API key", "Tavily API key", "Kagi API token" or "Exa API key"; a key row takes a secret name (placeholder "Secret name"), never the key itself |
| 4 | Store the key | Terminal: `imperium secret set <name>`; type the name into the row | The row shows the name only, says whose it is and offers "Remove"; a session's search succeeds |
| 5 | Fallbacks | "Add a fallback", then "Move ... earlier", "Move ... later" and "Remove fallback ..." on each item | The added provider's row appears; the order is the order tried; removing hides its row and keeps a stored value, which then shows under "Keys not in use" with its provider and "Remove" |
| 6 | Domains (under "Advanced") | "Allowed domains" (one per line) | Fetching other domains is refused with a message naming the setting |
| 7 | Cache and downloads (under "Advanced") | "Fetch cache lifetime (seconds)", "Fetch cache size (MB)", "Largest download (MB)", "Browser downloads folder" | Numbers accepted; empty means default |
| 8 | robots (under "Advanced") | "robots.txt" (respect, off) and "Unreadable robots.txt" (allow, deny) | Fetch obeys; a blocked page explains robots as the reason |
| 9 | Archived copies (under "Advanced") | "Archived copies of blocked pages" | Blocked pages may be read from an archive when on |
| 10 | Browser tools | "Browser tools", "Browser path", "Headless browser" | Off: no browser tools; a path override changes the executable; headless off shows a visible browser (Browser panel, WEB-02) |
| 11 | Prove | In a session ask the agent to search the web and fetch a page | A cited answer; tool calls show provider and URL |

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `web.enabled` | Web tools | toggle | Offer web_fetch (and web_search with a provider) to agents. | user only |
| `web.search` | Web search provider | select | none, local (default), searxng, brave, tavily, kagi, exa | user only |
| `web.local.engines` | Local search engines | list, one per line | The search engines local search asks; a refused or unknown name is not saved. | user only |
| `web.local.safe_search` | Local safe search | select | off, moderate, strict | user only |
| `web.local.timeout_s` | Local engine timeout (seconds) | number | How long local search waits for one engine, 1 to 30. | user only |
| `web.local.idle_stop_s` | Stop local search after idle (seconds) | number | 0 keeps it running. | user only |
| `web.searxng_url` | SearXNG URL | text | A SearXNG instance with the JSON format enabled. | user only |
| `web.api_key` | Search API key | text (secret name); under "Advanced" until set | Keychain secret holding the Brave, Tavily, Kagi, or Exa key; a provider's own key below wins over it. | user only |
| `web.search_fallback` | Search fallback providers | ordered list with "Add a fallback" (search results show one per line) | Providers tried in this order after the one above when it is blocked, fails or finds nothing: local, searxng, brave, tavily, kagi, or exa. The result says which one answered. Empty: no fallback. | user only |
| `web.brave_key` | Brave Search API key | text (secret name) | Keychain secret holding your Brave Search API key. | user only |
| `web.tavily_key` | Tavily API key | text (secret name) | Keychain secret holding your Tavily key. | user only |
| `web.kagi_key` | Kagi API token | text (secret name) | Keychain secret holding your Kagi Search API token. | user only |
| `web.exa_key` | Exa API key | text (secret name) | Keychain secret holding your Exa key. | user only |
| `web.archive_fallback` | Archived copies of blocked pages | toggle | Off by default. When web_fetch meets a CAPTCHA or bot-protection challenge, ask the Wayback Machine (web.archive.org) for a copy; the result says it is archived and when. Sends only the page's URL, and only for public pages: never for URLs with credentials, single-label or private-network names (.local, .internal, .corp, .lan, .home.arpa), private or loopback addresses, or names that resolve to them. | user only |
| `web.allow_domains` | Allowed domains | list, one per line | Domains web_fetch reads without asking (subdomains included). | user only |
| `web.cache_ttl_s` | Fetch cache lifetime (seconds) | number | How long web_fetch reuses a page it has read; 0 turns the cache off. Pages with Cache-Control no-store, private or no-cache, cookies, or authentication are never cached. | user only |
| `web.cache_max_mb` | Fetch cache size (MB) | number | The most disk the web_fetch cache may use; the oldest pages go first. 0 turns the cache off. | user only |
| `web.robots` | robots.txt | select | respect, off | user only |
| `web.robots_unreachable` | Unreadable robots.txt | select | allow, deny | user only |
| `web.browser` | Browser tools | toggle | Offer browser tools (Chrome, Chromium, or Edge over CDP). | user only |
| `web.browser_path` | Browser path | text (typed path, no picker) | The browser to drive; found automatically when empty. | user only |
| `web.headless` | Headless browser | toggle | Run the browser without a window. | user only |
| `web.download_dir` | Browser downloads folder | text (typed path, no picker) | Where browser_download saves files, an absolute folder. Empty means a downloads folder in the session's scratch folder. | user only |
| `web.download_max_mb` | Largest download (MB) | number | The largest file browser_download saves; 0 turns downloads off. Browsers never download on their own. | user only |

Success criteria

- Each setting persists (source badge empty, "reset" available); agents obey on new sessions; no key appears in config or UI.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | Provider chosen, no key | A tool call error names the missing secret |
| 3 | SearXNG URL unreachable | Search error shown in the tool result |
| 4 | Secret name invalid (uppercase, > 64 chars) | Daemon rejects; row reverts |
| 6 | Wildcards | Domain list accepts exact hosts; record pattern behaviour |
| 10 | Browser path wrong | Browser tool errors with the path |
| any | Browser preview | Saves fail for user-only keys (S-01) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-10 | Settings row protocol (README SRP) | as SRP | as SRP | as SRP |

Variants

- As SRP: 560px, light/dark, 200% scale.

What changed

- 2026-12-28 UX1/WEB-1: only the providers in use show their keys, fallbacks are an ordered list, other settings are under "Advanced"; search finds hidden rows; not yet walked.
- 2026-12-22 node 70/4: step 1 shows the Local search card, step 3 has the provider local, which is the default, and four `web.local.*` rows were added; not yet walked.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
