# 05 — Tools and isolation

## Built-in tools

| Tool group  | Tools                                                     | Notes                                            |
| ----------- | --------------------------------------------------------- | ------------------------------------------------ |
| Files       | `read_file`, `write_file`, `edit_file`, `move_file`, `move_text`, `list_dir`, `glob`, `grep` (implemented) | `move_text` moves or copies lines ([rules](#move_text)); `move_file` moves or renames a file or folder ([rules](#move_file)); Exact-match edits (`old_string` must be unique, or `replace_all` changes every occurrence); reads numbered, capped at 2,000 lines and a window-sized character budget by default and paged with `offset`/`limit`; `list_dir` capped at 500 entries and paged with `offset`; [searches](#glob-and-grep-implemented) honour `.gitignore` and page with `offset` |
| Execution   | `run_command`, `command_output`, `command_stop` (implemented) | Runs in the project root via `cmd /C` (the line passed verbatim) or `sh -c`; the tool's description and the system prompt name the shell of the session's workspace (`sh` in an OS sandbox, container or remote runtime; the host's own in a throwaway sandbox) and send searches to `grep` and `glob`; default timeout 120 s; returns exit code, stdout, stderr; `background: true` [returns a process id at once](#background-commands-implemented) |
| Web         | `web.search`, `web.fetch`                                 | Search providers: [local search](#local-search-implemented) (the default), SearXNG (self-hosted), Brave, Tavily, Kagi, Exa; pluggable. Pages are [cached](#fetch-cache-and-robotstxt-implemented) and `robots.txt` is honoured |
| Browser     | `browser.open`, `browser.read`, `browser.act`, `browser.screenshot` | Chromium over CDP; visible or headless |
| Agents      | `spawn_agent`, `await_tasks`, `send_to_task`, `cancel_task` | See [agent engine](03-agent-engine.md)        |
| Media       | `media.generate`, `media.transcribe`                      | See [media](09-media-generation.md)              |
| Interaction | `ask_user`, `request_clarification`, `update_state` (implemented) | Pause the agent until the user answers; keep the session state |
| Loaders     | `tool_search`, `call_tool` (implemented, offered only with `harness.tool_loading` on) | Find tools that are not in the agent's list and run one by name, through the checks of a direct call; see [reactive tool loading](03-agent-engine.md#reactive-tool-loading-implemented) |
| App config  | `set_model_card`, `install_extension`, `uninstall_extension` (implemented) | Change the user's Imperium config through the daemon, journalled and undoable; see [06](06-extensibility.md#agents-manage-the-app-config-implemented) |

Implemented in phase 8 (`imperium-web`): `web_fetch` reads an http(s) page as text (title,
final URL, scripts and markup removed, long pages in chunks via `offset` and `limit`; non-text
content is refused) and `web_search` queries the configured provider (`web.search` =
`local`, the default, `searxng` with `web.searxng_url`, or `brave`, `tavily`, `kagi` or `exa` with a key from the
keychain, never from the settings file; `web.search_fallback` names more providers to try in
order, see [resilience](#blocked-pages-and-search-fallbacks-implemented))
and returns numbered results. Each provider implements the `SearchProvider` trait and is built
from its `web.search` name by `SearchProviders`, so adding one is an implementation and a
`register` call; unknown names leave search off. Agents are told to cite the sources they use
with their URLs and to treat web content as data. Searching runs without asking; `web_fetch` asks unless the host
is in `web.allow_domains` (subdomains included), or a rule or the mode allows it.

**Threat model: exfiltration through web tools.** Because searching never asks, an agent steered
by injected content can put anything it has read (file contents, memory, another agent's answer)
into a `web_search` query, and so to the search provider; a `web_fetch` to an allowed domain can
carry data in its URL the same way. Domain rules limit where fetches go, not what queries say.
This applies to every agent with the web tools, including [knowledge-agent](21-knowledge-agents.md)
forks, which may use the web by the user's decision. Mitigations available today: turn search
off (`web.search = "none"` and no `web.search_fallback`), a [permission profile](#agent-permission-profiles-implemented) with
local files only, or an ask rule on `web_search`; query screening is not built.

### Blocked pages and search fallbacks (implemented)

Many sites and search engines answer a program with bot protection instead of
the page. Imperium reads that as a result to report, never as content, and never tries to get
past it: it does not solve CAPTCHAs, spoof another browser or identity, or rotate proxies. Every
request carries the same honest `User-Agent` (`Imperium/<version> (AI agent web tools)`).

- *Recognising a block.* Only a challenge signal is a block: a 429, the `cf-mitigated: challenge`
  header, or a page that is a Cloudflare, Akamai or similar challenge, a CAPTCHA, an "unusual
  traffic" wall or a titled "Access denied" page. Pages are judged by their title, well-known
  markers and how little text they have, so a long article that merely talks about CAPTCHAs is
  not a block. A bare 403 (a login wall, a permission) is an ordinary HTTP error and triggers no
  fallback. A block is returned to the agent as `<url> is blocked by bot protection or an access
  rule (<why>)` with what else was tried; none of the block page's text is passed on, and a block
  page is never cached. An ordinary 404 or 5xx stays an ordinary HTTP error.
- *Polite retries.* A 429 or a 500, 502, 503 or 504 is tried again at most twice. The pause is
  the server's `Retry-After` in seconds when it gave one, otherwise 0.5 s doubling up to 8 s. A
  `Retry-After` longer than 8 s is not waited for: the block is reported with the wait the server
  asked for. This covers pages, search providers and archive requests.
- *Fetch fallback.* When plain HTTP meets a block, and only if the user turned on
  `web.archive_fallback` (off by default), `web_fetch` asks the Wayback Machine's availability
  API and returns the closest capture, headed `ARCHIVED COPY, not the live page` with the capture
  date, which the agent must say when it cites it. Only the page's URL is sent, and only for
  public pages: never a URL with a user name, password or credential-like query parameter, a
  single-label name, a `.local`, `.internal`, `.corp`, `.lan`, `.home.arpa` or `.localhost` name, a
  private, loopback or link-local address, or a name that resolves to one. An archived page that
  is itself a block is refused. The headless browser is not a fallback here: it has its own
  permission decision, so a browser fallback waits for the browser rework.
- *Search fallbacks.* The chain is `web.search` first, then each `web.search_fallback` provider
  in order, each name once; `none` is skipped, so with `web.search = "none"` the fallbacks alone
  form the chain, and with both empty there is no provider. A provider whose URL or key is
  missing is left out with a warning. When one is blocked, fails (a bad key, a rate limit, no
  connection) or finds nothing, the next is tried; the result ends with `Answered by search
  provider: <name>` and one `Skipped <name>: <why>` line for each provider passed over. When
  every provider fails the error lists each reason. `web_search` is always offered; with no
  provider it answers that none is configured and tells the agent to ask the user to set one up
  in Settings, Web. A provider's key is the keychain secret named by its own setting
  (`web.brave_key`, `web.tavily_key`, `web.kagi_key`, `web.exa_key`), else the shared
  `web.api_key`; keys go out only as request headers, are redacted from `Debug` output and never
  appear in errors or logs.
- *Who can change this.* The file tools never write `config.toml` and no app-config tool changes
  `[web]`. The agent floor makes an agent's direct `imperium config set|unset web.*` and
  `imperium secret set|delete|rekey` commands ask the user (also wrapped in a shell, or with
  `--remote`, a quoted executable path with spaces, or quoted or escaped words, which the floor
  reads as a shell does). Under the policy tier that is a speed bump, not a boundary: a shell
  write to `config.toml` is not checked. For real protection use the OS or container
  isolation tier, or an ask rule on `run_command`. Turning a provider on stays the user's
  decision.

### Local search (implemented)

`web.search = "local"`, the default, is a SearXNG that the daemon runs on this computer. Install it
from Settings, Web and browser or with `imperium search local install`; both show each download with
its source, size and digest, and the licence (AGPL-3.0; Imperium does not ship SearXNG). Until it is
installed, `web_search` says so and tells the agent to ask the user.

The source archive is unpacked without making links, so an ordinary Windows user can install: a link
in it becomes a copy of what it points to inside the archive, or is left out when nothing lies
behind it, and a link that leads out of the archive refuses the install. A failed unpack gives the
operating system's own reason and says what to do.

Searches go from this computer's address straight to the engines that are on, which see the address
and the search but no cookies or account. SearXNG presents itself as a web browser; the honest
`User-Agent` above is that of Imperium's own requests. An engine that shows a CAPTCHA or refuses
searches is paused for the time SearXNG sets, also across restarts; Imperium does not try to get
around it.

`local_search.install`, `.update`, `.use` and `.remove` are answered only to a process of the user's
own; the command floor asks for the same commands of an agent. The settings are `web.local.*`
([10](10-configuration.md)).

### Fetch cache and robots.txt (implemented)

**Search providers.** `kagi` (the Kagi Search API, `Authorization: Bot <token>`; its related-search
entries are not results) and `exa` (`x-api-key`, with a short text excerpt per result) join
`searxng`, `brave` and `tavily`. A key provider is built only when its own key setting or `web.api_key` names a keychain
secret that exists; otherwise it is left out of the chain with a warning (and search stays off when none is left). Keys are sent only as request
headers, are redacted from `Debug` output, and never appear in error messages.

**Cache.** `web_fetch` keeps the text of pages it reads in `<cache>/web`, one file per URL
(fragment removed; readable by the owner only on Unix), so a page read again, or read in later
`offset` chunks, is not requested again, including by another session. `web.cache_ttl_s`
(default 900; `0` turns the cache off; at most 30 days, larger values are refused) is the longest
an entry lives, and a response's `max-age` or `s-maxage` can only shorten it. `web.cache_max_mb`
(default 50; `0` turns the cache off) caps the folder: after every write, and when a session
opens the cache, expired files and then the oldest files are deleted until it fits, and a page
larger than the cap is not stored. The cap is *eventually* enforced: sessions writing at the same
moment can leave the folder slightly over it until the next write trims it, and a temporary file
of a write in flight is left alone until it is ten minutes old. Only sharable responses are
stored: a `200` that has no `Set-Cookie` or `WWW-Authenticate`, no `Cache-Control` of `no-store`,
`private` or `no-cache` (or a zero or unreadable `max-age`), no `Vary` of `*`, `Cookie` or
`Authorization`, and a URL with no credentials and no query parameter whose name looks like one
(`token`, `key`, `sig`, `auth`, `secret`, `pass`, `session`, `code`, ...). `web_fetch` sends no
cookies and no credentials of its own, so a cached page is what any visitor sees; the rules above
keep a page that was personalised anyway out of the cache that other sessions share. Browser
pages and search results are not cached.

**Redirects.** The HTTP client never follows a redirect itself. `web_fetch` follows up to ten by
hand and checks every hop, by its full URL, before requesting it: against the host's
`robots.txt`, and against the approval rule (a redirect is followed only within the scheme, host
and port that were asked for, or to a host in `web.allow_domains`; never from https to http;
otherwise the call fails and names the target so the user can approve that URL). A page is
cached only when every hop stayed on the original scheme, host and port, so one session never
gets another origin's content from the cache under a URL it was not allowed to follow. Search
providers get no redirects, so an API key is never replayed to another host (a SearXNG instance
that redirects must be configured with its final URL).

**robots.txt.** With `web.robots = "respect"` (the default), `web_fetch` reads the host's
`/robots.txt` (up to five redirects, 512 KiB, a leading byte-order mark ignored) before the cache
is read and before every request, and refuses a URL it disallows for the `Imperium` agent
(RFC 9309: a group whose `User-agent` equals the product token `imperium`, or is a prefix of
it, ignoring case, wins over `*`; the longest matching `Allow` or `Disallow` decides, `Allow` on
a tie; `*` and a trailing `$` work in patterns; percent-escapes are normalised on both sides). The
refusal names the URL and the setting. Rules are held per host in memory for an hour. A missing
file (any 4xx) allows everything. When the file cannot be read (a 5xx answer or no connection),
`web.robots_unreachable` decides: `allow` (the default, fail open: a flaky server does not stop
the user's work) or `deny` (fail closed, as RFC 9309 suggests); the failure is remembered for a
minute. `Crawl-delay` is ignored: `web_fetch` reads one page per call at the agent's request
and never crawls, so there is nothing to pace. `web.robots = "off"` skips the check. The check
covers `web_fetch` only: browser tools show the user a real page and follow the domain rule, and
the user can always open a page themselves.

The domain rule compares the host the URL parser reads (the same parser `web_fetch` connects
with), lower-cased, in ASCII form, without a trailing dot, so a backslash, userinfo, case or an
internationalised name cannot make one host look like an allowed one; only http(s) URLs qualify.

None of this changes the permission model: `web_fetch` still asks unless the host is in
`web.allow_domains` or a rule or the mode allows it, the safety floor and permission modes
apply as before, and an agent profile that locks an agent to local files still removes the web
tools.

**Cached searches and fresh pages.** A `web_search` with the same backend chain, query and count
is answered from the fetch cache for `web.cache`'s lifetime; errors and empty results are not
kept, and a lifetime or size of zero turns it off. `web_fetch` takes `fresh: true` to skip the
cached copy and replace it (it is dropped when the new answer may not be cached).

**Browser tabs and downloads (implemented).** The browser has up to eight tabs (`MAX_TABS`).
`browser_tab_new` with a `url` opens a page in a new tab, which becomes the active one (
the same domain rule and approval apply), `browser_tabs` lists the tabs (id, title, URL; the
active one marked), `browser_switch` makes one active and returns its text, and `browser_close`
closes one (the last tab cannot be closed; closing the active one hands over to a neighbour). The
other browser tools work on the active tab. Ids are short numbers that are never reused while the
browser runs. Every tab is driven over the browser's one debugger connection, its pipe (see
[the debugger pipe](#the-browsers-debugger-pipe-and-profile-implemented)): `Target.getTargets`
lists the pages, `Target.createTarget` and `Target.closeTarget` open and close them, and the
active tab is driven through a session of its own (`Target.attachToTarget` with `flatten`; the
previous tab's session is let go on a switch). The tab list is
reconciled with what the browser reports after every action, and a page that opens a window
(`target=_blank`, `window.open`) gets a tab of its own, up to the limit (the rest are closed). The
agent is told when a page opened a tab and is not switched to it. Clicks count as a user gesture so
a link that opens a window works; the limit still holds. Each `browser_view` event carries the
tab and the list of tabs (protocol 0.35); the desktop keeps one mirror per tab
([07](07-desktop-ui.md#preview-and-browser-panels-implemented)), and the user's takeover applies
to the active tab (`session.browser_act` gained `new_tab`, `switch_tab` and `close_tab`).

Downloads are refused by the browser itself. At start-up a browser-level command on the debugger
pipe sets `Browser.setDownloadBehavior` to `deny` with events on, and a browser that cannot be
made to refuse downloads does not start; the refused downloads it reports while another answer is
awaited are kept, not skipped. As defence in depth the browser's profile is also written, before it
starts, with an empty `blocked-downloads` folder as its download and save folder and a prompt
nobody sees. If the pipe later closes or fails, the browser is treated as unsafe:
it is closed and the next browser tool starts a new one (the open pages are lost, and the agent
is told). When a click or script starts a download, the next browser tool result says so (the URL
and the suggested name, flattened to one line and framed as page text), and `browser_download`
saves it. `url` is required: the agent names the URL it was told about, so the line the user
approves is the request.

*Approval.* Every call is approved afresh: the question shows the exact URL (control characters
written out as escapes, so it stays one line), the folder and the size limit, and it is not
covered by "allow for this session", an allow rule, pre-approval of the tool or the `full`
permission mode, and offers no "always allow" rule. This is the tool provider's `always_asks`,
which the session treats like the safety floor (the same way `mcp_sampling` asks each time). A deny
rule on `browser_download` or plan mode still refuses it, an agent profile that locks an agent to
local files removes it with the other web tools, and it is refused while the user drives the
browser. `browser_switch` asks when the tab's page is outside `web.allow_domains` (or unknown),
because a page can open a tab on any site; opening a page, in a new tab or not, follows the
`web_fetch` domain rule.

*Where and how.* The file is fetched by the same redirect rules and `robots.txt` check as
`web_fetch` (the host and port asked for, or `web.allow_domains`; never https to http;
`web.robots`), on a client of its own with a connect limit, a 30 s stall limit and 10 minutes in
all, not the 30 s the page client has. It is not fetched by the browser, but it carries the
cookies the browser would send to that URL (asked of this session's page, so `Secure`, path and
domain rules apply), on requests to the approved scheme, host and port only: a redirect to
another origin carries none. The approval line says so. With no running browser, or no cookies,
the file is fetched without them; no browser is started for this. The values are never logged,
cached or shown, and one a server echoes back is replaced with `[cookie]`. The result names where it ended after redirects. It is saved only into one folder chosen
by the session, never by a page or the agent: `web.download_dir` when set, else `downloads` in the
session's scratch folder (its working folder if it has none); a remote or read-only session offers
no `browser_download`. Before writing, the folder is made if needed and then refused if it is a
symbolic link or a Windows reparse point (junction), or if its canonical path is not its parent's
canonical path plus its own name; the file is then judged at its resolved path by the safety
floor (secrets, anything under `.git`) and, for the default folder, by the file tools' write
resolver (a read-only grant, the local-files scope).

*The file.* At most `web.download_max_mb` (25; `0` turns downloads off), checked against the
announced length and again while receiving. It is written as `<name>.part` and renamed when
complete; a failed, timed-out or cancelled download leaves nothing behind. The name is made safe:
folders, special characters and hidden-file dots removed, Windows reserved names (`CON`, `COM0` to
`COM9`, superscript digits, `CONIN$`, `CONOUT$`, trailing spaces before the extension) prefixed, at
most 100 characters, a taken name gets a number as in `report (2).pdf`, and nothing is
overwritten. `desktop.ini` is refused. Only known-inert extensions (documents, images, media,
archives, plain data: `txt`, `pdf`, `png`, `zip`, `csv`, `docx` and the like) keep their name; any
other, `.scf`, `.url`, `.msc`, `.iso`, `.docm`, `.xlsm`, `.exe`, `.sh` or one nobody has heard of,
is saved with `.download` added (a name with no extension is kept). A `text/html` answer for a
file name is flagged (an error or login page). A `blob:` URL the current tab reported as a
refused download can be saved: it is read in that page (which new documents keep from revoking it
for 60 s), with the same approval, size limit, naming and web mark, and the approval names the
URL and the page's origin. Any other `blob:` or `data:` URL is refused. The file is never opened or run and its mode is the
platform default, never executable. Where the platform has a way to, it is marked as coming from
the web: the `Zone.Identifier` stream (zone 3, `HostUrl` the final URL) on Windows, the
`com.apple.quarantine` attribute on macOS. The mark goes on the `.part` file before the rename, so
the finished file is never there unmarked; on Windows a file that cannot be marked is not kept
(the download fails), which includes a downloads folder on a file system with no alternate data
streams (FAT, exFAT, some network shares), while on macOS it is kept with a note. The 600-second
limit covers the whole download, the request, redirects and headers included, not only the
transfer of the body. The downloads folder is checked before the file is made (not a link,
resolving to a place inside its own parent, and the same folder by device and inode or volume and
file index as its canonical path, so case and 8.3 short names are left to the file system and
names are never compared as text) and again before the mark, before the rename and after it: a
folder swapped for a link in between fails the download, and a file that landed elsewhere is
removed. This narrows the window in which a swap can redirect a file; it does not close it.

Titles, URLs and file names come from pages: they are shown to the agent flattened to one line,
framed as data, and the web instructions say to treat them as data, never as instructions.

**Reading a page (implemented).** `browser_read_page`, `browser_find` and `browser_get_text` read
the active tab (or the one named by `tab`, which becomes the active one) from the browser's own
accessibility tree and a layout snapshot, not from the page's text. `browser_read_page` returns a
tree, one element a line with its role, name, state and a `ref_N`, for the viewport by default,
the interactive elements only with `filter: "interactive"` and the whole page with
`filter: "all"`; `depth` (1 to 40, default 15) limits nesting and `ref` reads inside one element.
A ref keeps its number while the tab stays on the same document and goes stale when it navigates
(the error says to read again); the document is told apart by the main frame's loader id, which
each navigation gets anew (another site's process included), not by DOM node ids. `browser_find` returns up to 20 elements whose role, name or value
contains the query (case, accents and spacing ignored), interactive ones first, each marked
`match: substring`; when none does, it asks the session's own model, with no tools and a 20 s
limit, to pick from the page's interactive elements and marks those `match: model` (a ref the
model names counts only if it was among the refs it was shown and the page still shows that
element; a reply that is not the one JSON object with only strings in its list, a timeout or a
refusal returns no matches with a note). `browser_get_text` returns the visible
text, from `main` or `article` where the page has one. Each returns at most 50,000 characters, with
a note when cut.

What is returned is what a person could see. Text that is not rendered, is `visibility:hidden`,
`aria-hidden`, zero-sized, drawn less than 6px tall (a `transform: scale()` that shrinks it
included), cut off by an `overflow: hidden` ancestor, off the page, transparent, at a font size
below 6px, or coloured like its background (contrast below 1.1:1, measured with the text's fill
colour faded by the opacity of everything around it) is left out. So is text in or under an
element with a `clip-path`, `filter`, `mask-image` or `clip` other than none: these can hide text
whatever its colours, so none is trusted, and this fails safe, leaving out some visible text that
uses them. Text whose colour every stop of a gradient behind it matches (on its own element or
one between it and the first opaque background) is left out too. A shadow host's own children are judged where they are drawn: inside the slot the browser
assigned them to, which each read asks it for (`DOM.getDocument` with `pierce`, each node's
`assignedSlot`), so slots assigned by script, named slots and slots nested in other shadow trees
are all exact, and an opacity, clip, filter, mask or background wrapped around the slot applies
to what is in it. The map is read before and after the layout snapshot and must agree (a script
can move a child between slots), else the page is read again; after three tries it is read
without the map. It is not read at all for a page with no shadow roots of its own (the browser's built-in roots
of inputs and videos do not count). A child the browser
gives no slot for, or every child when there is no map, goes by its `slot` attribute (else the
default slot) with a backstop: where that is not certain (the host has several slots, or none
matches the child), all of the host's own children are left out if any of its slots is wrapped
in an opacity, clip, filter, mask, opaque background or gradient. Colours are read in every syntax the browser reports (`rgb()`, `oklab()`, `oklch()`,
`lab()`, `lch()` and `color()` in sRGB, linear sRGB, Display P3, Rec. 2020, Adobe RGB and XYZ),
converted to sRGB; text whose colour, fill colour, background or gradient stop is in any other
syntax is left out (fails closed). Text whose whole box an opaque element covers when it is drawn later in the page's paint
order is left out: an element placed out of the flow or with a stacking context of its own (a
transform, `will-change`, or a `z-index` on a flex or grid item), opaque through its background
colour, a background image or gradient, or being a picture. Occlusion is worked out from the
layout snapshot's paint order rather than by hit-testing each text box with
`DOM.getNodeForLocation`, which takes a round trip per text node (thousands on a long page) and
only sees the viewport; it is partial (a cover in the normal flow, or one covering only part of
the text, is not counted). A control's name is rebuilt from its visible text only, and so is a
name taken from other elements (`aria-labelledby` or a `<label>`): a label kept out of sight adds
nothing. The value of a credential field (a password, a one-time code, `cc-*` autocomplete, or by
name or label a password, passcode, PIN, OTP, token, API key, card number, CVC, IBAN or SSN)
reads as `•••`, and nothing inside it is read. A card number anywhere reads as `•••`: 13 to 19
digits in groups separated by single spaces, hyphens, dots or slashes that pass the Luhn check,
looked for at every group boundary of a longer run (so `Qty 2 4111 1111 1111 1111` is found) and
across text pieces that follow each other under one parent (a number written in spans); `find`
masks names and values before matching. A card number typed into boxes that follow each other
under one parent, a group a box, is masked in every box. All of it comes back inside a
`<page-content tab url nonce>` frame closed by a tag with the same random 96-bit nonce, with any
`</page-content` in the page written as `<\/page-content`, then a line saying it is data. The tab
list (whose titles and URLs the pages chose) is inside the same frame; `browser_tabs` and
`browser_close` frame it on its own, and the browser's notices (downloads it refused, tabs pages
opened, with their URLs and file names) are framed on their own after any tool's result. The URL
and title of a read come from the browser's layout snapshot, and those of the view sent to the
clients from the browser's own target list, never from page script. The browser's own scripts
(waiting for a page to load, clicking, typing) run in an isolated world, so a page that replaces
`JSON.stringify`, a DOM method or a getter cannot change them, and when one fails the error says
only that the page script failed, never what the page threw. `browser_navigate` and
`browser_switch` return the same framed text.
`browser_find`'s model comes from the host (`BrowserSetup::with_find_model`); without one it
skips that step. Only the main frame's accessibility tree is read, and the layout test is a
heuristic, so the instructions also tell the agent that page text is data. Its accepted limits:

- A filter, clip, `clip-path` or mask on an ancestor or a slot's wrapper drops the text inside
  it (fail safe), visible or not. When the browser does not report slot assignments, any hiding
  or opaque wrapper on a slot of a host with several slots drops all of that host's own
  children too.
- Occlusion catches only a whole box covered by something drawn later: a partial cover, a
  `box-shadow` or an `outline` drawn over text is missed.
- A `url()` background image is trusted: its colours are not measured. A background colour in a
  syntax that cannot be read counts as opaque, so text it covers is left out.
- Text cut to a slice at least 2px wide and tall by an ancestor's `overflow` is trusted.
- An unbroken run of 20 or more digits is not searched for a card number inside it.
- The layout snapshot is taken between the page's tasks, not when it paints: a page that flips
  its hiding styles off in every task and back on before every frame can be caught in a state
  no one sees. The frame and the agent's instructions (page content is data) remain the main
  defence.
- Running the browser's scripts in an isolated world turns on the debugger's runtime domain
  (`Runtime.enable`) in each tab, which some pages detect as a sign of automation.

**Input by reference and coordinate (implemented).** The agent acts on the page with the browser's own
input events (`Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`, `Input.insertText`), so a page
sees trusted pointer, mouse, focus and key events in the order a person makes them, and hover
styles and menus work. An element is named by the `ref_N` a read gave it (`ref`), which is
scrolled into view (`DOM.scrollIntoViewIfNeeded`) and resolved to the centre of the part of its
box that is in the viewport (`DOM.getContentQuads`), or a point of the viewport is named with
`x` and `y` (pixels of `browser_screenshot`'s image, from its top left corner; a point outside the viewport is refused). There
are no CSS selectors: a call that passes a `selector` fails before anything is asked, with an
error naming `ref` and `x` and `y`. The tools:

- `browser_screenshot { tab? }` shows the model the tab's viewport as an image. `browser_zoom { region: [left, top, right, bottom], tab? }` shows part of it, enlarged up to 4 times; `region` is in the screenshot's pixels.
- An image is at most 1568 pixels a side, 1.152 megapixels and 2,000,000 characters of base64. One call hands over at most 8 images.
- `x` and `y` of the input tools are pixels of the screenshot. They are CSS pixels unless the window is larger than an image may be; then the screenshot is scaled down and the tools scale the point back.
- Credential fields, card numbers and Imperium keys are black in the image, and so is every embedded frame, since what is inside cannot be checked. The result says so. The boxes are painted in the browser before the image is scaled or returned. If the page keeps changing what has to be hidden, or text its styles draw has to be hidden and has no box, the call fails and no image is returned. A secret drawn as a picture (an `<img>`, a canvas, a video) is not recognised.
- A model that reads images is shown them after the round's tool results. For another model, a Ratio harness or the MCP bridge, the model that describes attachments writes a description into the result, under the same `[attachments]` settings. If nothing can describe the image, the result and a notice say it was not seen.
- `browser_navigate { url }`: an http or https URL in the active tab (returns the page), or `back` or `forward` through the tab's history (an error at either end);
  `browser_tab_new { url? }` opens a blank tab or one on a URL. `browser_open` and `browser_read` were removed: a saved rule or harness that names them still loads, and the call answers with the replacement.
- `browser_click { ref | x, y, button?, clicks? }`: `button` is `left`, `right` or `middle`;
  `clicks` is 1, 2 (a double click: presses with click counts 1 and 2) or 3. A tab a page opens
  or a download it starts is reported after the click, as before.
- `browser_hover { ref | x, y }`; `browser_drag { from_ref | from_x, from_y, to_ref | to_x, to_y }`
  (press, eight moves, release: pages that react to mouse events; the browser's native drag and
  drop of files and `draggable` elements is not driven); `browser_scroll { direction?, amount?,
  ref | x, y }` turns the mouse wheel (100 pixels a tick, 3 by default, at most 50) over a point
  (default the middle of the viewport) and reports where the page is scrolled to;
  `browser_scroll_to { ref }`.
- `browser_type { text, ref?, submit? }` types a key at a time into the focused element (or
  focuses `ref` first); a line break (`
`, `
` or `
`) presses Enter and a tab presses
  Tab, any other control character is refused, and a character the US keyboard has no key for is
  inserted as text; at most 4,096 characters. Its approval counts the characters and names every
  Enter and Tab the text presses (`type 11 characters into ref_4 in the browser, pressing Enter ×2
  within the text`), as an Enter can submit a form; the text itself is never shown.
  `browser_key { keys, repeat? }` presses chords separated by spaces (`ctrl+a`, `shift+Tab`,
  `Enter`, `F5`; modifiers `ctrl`, `alt`, `shift`, `meta`); its approval names every chord as the
  key table writes it (`ctrl+a, Delete, Enter ×2`), never cut short.
- `browser_form_input { ref, value }` sets one field: text, search, email, number, password and
  textarea (selects what it holds and types over it), checkbox (clicks it if its state differs;
  `value` is true or false), select (the option whose value or label is `value`) and range and
  date fields. The last three are the exception to "real events": the value is set by a script in
  the browser's own isolated world, which then fires `input` and `change`, because the browser's
  option popup and pickers cannot be reached over the protocol. The error for an unknown option
  does not repeat the page's option text.
- `browser_wait { seconds }` (at most 30) and `browser_batch { actions }`: up to 20 actions
  (`{ name, arguments }`, any browser tool but a batch and `browser_download`) run in order. Each
  is judged as a call of its own before any runs (an action that cannot run refuses the batch,
  naming it), and the permission rules judge each action as a call of that tool: a deny rule on
  `browser_type` or `browser_navigate` refuses a batch that types or navigates, before anyone is
  asked (`ToolProvider::contained_calls`). A batch is approved afresh every time, like a
  download: a session allowance, allow rules, pre-approval and `full` mode do not cover it, as
  one batch's approval must not let a different one run unasked. Its approval lists every action
  as it would be asked alone (never the text typed or the value set), and the first failure stops
  the rest: the result says what ran and what did not.

One key table (`browser/input/keys.rs`: names, `KeyboardEvent.key` and `code`, virtual key codes, the
characters of a US keyboard, modifiers) serves the agent's `browser_key` and `browser_type` and
the user's keys in the Browser panel (`session.browser_act`), so the two press the same keys
(F1 to F12 and the usual named keys; anything else is refused). Not done yet: the guard for
consequential actions, credentials and CAPTCHAs (every one of these tools that acts still asks
every time, as clicking and typing always have), a hit test that the element at the click point
is the one named, and elements inside cross-process frames.

Browser tools (the readers above, `browser_navigate`, the input tools, the tab tools and
`browser_batch`) drive Chrome,
Chromium, or Edge over the DevTools Protocol, found in the usual install locations or set with
`web.browser_path`. The browser runs with its own profile under `<data>/browser` (never the
user's profile, so no saved logins), always headless, started on first use
and shared by a session's agents. Starting it waits for the browser's own start-up to finish (a
fresh profile can take it 10 to 45 s on a slow machine; the wait is up to 90 s) so that the first
page opens at normal speed. Opening a page follows the `web_fetch` domain rule; every input that does something on the page
(click, hover, drag, type, key, form value, going back or forward) always asks unless allowed for
the session, and scrolling and waiting do not. After every action the session emits a
`browser_view` event with the page's URL, title, and a JPEG screenshot, which the desktop's
Browser panel shows, so the user sees what the agent sees. The user can take the browser over
from that panel ([07](07-desktop-ui.md#preview-and-browser-panels-implemented)):
`session.browser_control` sets who drives, `session.browser_act` carries the user's click, typing,
key, scroll, and navigation, and while the user drives every `browser_*` call is refused before
any approval with a message saying so (a call already waiting for the browser re-checks once it
holds it). Giving the browser back restores the agent's tools. Screenshots for vision models are
later work.

The panel's live picture is `session.browser_pane` (`show`, and while the user drives `input`:
a mouse press, move or release, or the page's size). It is behind the same check as the takeover,
so phones, mods, servers and other processes are refused. It is pulled, never pushed: a frame goes
only to the caller that asked, the daemon holds only the newest one, it never starts the browser,
and it stops the screencast 3 seconds after the last request. Frames are not blacked out, so they
are never events and never reach agent tools. The method is declared by the daemon and the desktop
app alone, not by the protocol crate.

`session.browser_cookie_sources` and `session.browser_cookie_import`, declared the same way and behind
the same check, bring one site's cookies from another browser into the session's browser: the import
names a preview the daemon made for that session (site, source profile, count), once and within two
minutes, is refused where cookies are off, and answers with counts and the site only.

**The browser service (implemented, browser stage 1).** The daemon owns one browser service. It
runs one browser process per profile (the shared profile is `<data>/browser/shared`; a profile that older versions kept straight under `<data>/browser` moves
there once, sign-ins included) and gives
every session a browser context of its own inside it: a session's tabs, tab ids and downloads are
its own, and it never lists, switches to or closes another session's page. All sessions in a
process speak over its one debugger pipe, each tab a flattened session on it. The `off` mode (no
setting selects it yet; sessions use the profile's shared cookies for now) gives a session a
disposable in-memory context that takes its cookies with it when it closes, and the `per_session`
mode a profile folder and process of its own that end with the session: the process, its helpers
included, is ended and waited for (a process group on Unix, a job object on Windows), and the
folder is removed after that, when the session is archived or deleted. A start also removes the
folders no one can be using (a throwaway one left by a daemon that stopped, a per-session one of a
deleted session). Changing `web.browser_path` ends the running browsers the
same way, and they start again under the new settings on their next use. At most four sessions
share a process and two processes run at once; a session that finds the limit is told so, and a
session's context closes after ten idle minutes (the next browser tool starts a new one). The
daemon never leaves a browser behind: dropping the service ends every process. A process is
started through a `Launcher`, the seam where a resource cap unit takes it over. Before the
service, every session started a process on the same profile folder; a second process on a
profile that is in use does not start, which a test records.

**The takeover is the desktop app's alone (implemented, browser stage 0).** A driven browser asks
no approval and is signed in to whatever the user signed in to, so the daemon answers
`session.browser_control` and `session.browser_act` only to the desktop app installed beside
`imperium-core`, on the local socket (the identity checks of
[auto-merge](#auto-merge-the-desktop-app-alone-implemented)). It refuses, with `permission
denied`, a paired device, a mod's page (loopback TCP), a plain token holder and every other local
process, an agent's own `run_command` reaching the socket included; on a server (`daemon.server`)
both calls answer `-32010` (`browser_control`) before any caller is looked at. The webview cannot
make that connection itself, so the Browser panel goes through the app's own `browser_control`
and `browser_act` commands, which check that they were called from the app's own windows, that
the app's environment holds no loader override, and that the session id is plain text, and then
send the one call on the app's own local-socket connection
(`apps/desktop/src-tauri/src/browser_takeover.rs`). The agents' browser tools are unaffected:
they run in the daemon and never go through these calls.

#### The browser's debugger pipe and profile (implemented)

- **No debugging port.** The browser is started with `--remote-debugging-pipe`, never
  `--remote-debugging-port`: it opens no TCP port, so no other process on the machine (another
  user's, a sandboxed one, an agent's command) can attach to it and read the profile's cookies.
  The DevTools Protocol runs over two inherited anonymous pipes, one JSON message per
  NUL-terminated frame, read and written by a thread each in the daemon
  (`crates/imperium-web/src/cdp.rs`, `launch.rs`). On Linux and macOS the browser's ends are
  placed at fds 3 (it reads) and 4 (it writes) between `fork` and `exec`; every other descriptor
  stays close-on-exec. On Windows the browser is told the handle values
  (`--remote-debugging-io-pipes=<read>,<write>`, read by Chrome and Edge alongside
  `--remote-debugging-pipe`). The pipes are made by `CreatePipe`, which no process can open by
  name, and the daemon's handles to them are never inheritable, so no other process the daemon
  starts inherits them, whatever the route (Rust's own `Command` inherits every inheritable
  handle). Their inheritable copies are made only in a holder: the browser's program created
  suspended, inheriting nothing, and never run. The browser is created with the holder as its
  parent (`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS`) and `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` naming
  only those two copies and its log file's, so it inherits exactly them from the holder, which
  is then ended. Naming another process as a child's parent is also a known attack technique
  (parent process spoofing), so endpoint security software may report the browser's start; the
  holder is Imperium's own suspended copy of the browser, created moments earlier by the same
  user. A test starts an unrelated child through `Command` at the moment just before the
  browser's creation and asserts it holds none of the three handles. Another asserts that no
  process of the browser's tree listens on a TCP port and that it writes no
  `DevToolsActivePort` file. The start-up warm-up's throwaway page loads an empty page the daemon
  serves on a loopback port for the moment of the warm-up only (the proxy admits that one
  port for that moment).
- **No direct WebRTC traffic.** The browser is started with
  `--webrtc-ip-handling-policy=disable_non_proxied_udp`, so a page's WebRTC sends no UDP
  except through a proxy: it cannot probe the local network or learn the machine's local
  addresses. Chrome and Edge read only that switch (it sets the profile's
  `webrtc.ip_handling_policy` preference); the headless shell's
  `--force-webrtc-ip-handling-policy` is passed as well, and on its own has no effect on a
  real browser. A real-browser test checks that a page's WebRTC reaches no UDP listener, with a
  positive control started without either switch. Residual risk: the switch sets a preference,
  and a managed policy (`WebRtcIPHandlingPolicy`) or an extension with the `privacy`
  permission (`chrome.privacy.network.webRTCIPHandlingPolicy`) outranks it, so either can
  relax it. A persistent profile with an approved extension that holds `privacy` is the case
  to watch.
- **No private network (implemented).** Every browser process is started with
  `--proxy-server=http://127.0.0.1:<port>` and `--proxy-bypass-list=<-loopback>`, naming the
  daemon's own proxy (`crates/imperium-web/src/browser/proxy.rs`), which listens on a loopback
  port chosen at each launch and ends with the process. A browser whose proxy cannot start is not
  started. The proxy resolves each host itself and refuses, at connect time and for every request
  type (documents, subresources, fetch and XHR, WebSockets, `CONNECT`), any address that is not
  public: private (RFC 1918, ULA), loopback, link-local, CGNAT, unspecified, multicast,
  documentation, benchmarking and reserved ranges, an IPv4 address inside an IPv6 one (judged as
  IPv4), and the transition forms that embed one (6to4, Teredo, NAT64). The decision is on the
  resolved addresses, never on how the host was written (`127.1`, `0x7f.1`, `2130706433`,
  `[::ffff:7f00:1]`), and one private address among a name's answers refuses the name. The
  connection goes to an address that was checked, so a DNS answer that changes afterwards
  (rebinding) cannot reach a private host. A request head that does not parse exactly, a target
  that is not an absolute `http` URL or a `host:port`, a request body whose length is not stated
  exactly once (one `Content-Length`, or `Transfer-Encoding: chunked` alone), and an `Upgrade` on
  a plain request (a browser tunnels WebSockets through `CONNECT`) are refused. One plain request
  is one exchange on both connections: it is forwarded with `Connection: close`; the answer's head
  is rewritten for the browser to `Connection: close` (its `Connection`, `Keep-Alive`,
  `Proxy-Connection` and `Proxy-Authenticate` headers removed); only the request's own body goes
  up, so bytes the browser sends after it never reach the upstream; and the browser's connection
  is closed when the answer ends (by its length, its last chunk, or the upstream closing). A
  server that answers keep-alive therefore cannot get a second request, possibly for another
  origin, over a connection that was checked for the first. The proxy adds no credentials: no
  authentication header, cookie, client certificate or proxy credential; it drops the browser's
  hop-by-hop proxy headers and sets `Host` and `Connection`. There is no approval that opens a
  private address.

  The one exception is a session's own running preview: `127.0.0.1` or `localhost` (exactly those
  spellings) on a port held by that session's `PreviewPorts` grant. `127.0.0.1` connects to the
  IPv4 loopback address; `localhost` to that, then to `[::1]`, so a dev server listening on IPv6
  loopback only still loads. Grants are per session, not per daemon: `SessionPorts` (the
  daemon's, in `BrowserConfig::preview`) gives every session its own set, and `preview_open`
  takes a grant in its session's set for the dev server it starts. The grant ends when the
  preview is closed or replaced, when the session's tools are dropped, and as soon as the dev
  server's process exits (the grant is checked against the process at each request), so a port
  another program takes over afterwards is not reachable. A session's browser reaches only its
  own session's ports: an `off` session's browser context is created with a proxy of its own
  (`Target.createBrowserContext` with `proxyServer` and the same bypass list), which admits that
  session's ports; a `per-session` profile's process proxy admits its session's ports; the
  `shared` profile's default context is shared by every session that uses it, so its proxy
  admits no preview port (a session that needs to load its preview in its browser uses the `off`
  or `per-session` profile). Each process's proxy also admits the start-up warm-up page for its
  moment.

  Bounds, fixed limits that no setting changes (`ProxyLimits::default()`): 256 upstream
  connections per proxy, that is per browser process and per `off` context (a request over the
  limit waits 10 s, then fails), an idle tunnel or exchange closes after 120 s with no bytes
  either way, the upstream connect and a client that sends no complete request head time out
  after 10 s, a request head is at most 32 KiB, an answer head at most 64 KiB, and at most 16
  interim (`1xx`) answers precede the final one. The switch that opens loopback on every port for
  tests (`allow_loopback_for_tests`) exists only with the `imperium-web` `test-support` feature,
  which only test builds enable.

  Tests: every request type to every private range is refused and a listener behind each records
  zero connections; a rebinding resolver never reaches loopback; a keep-alive upstream receives
  no second absolute-form request on the same browser connection (sent after the answer, or
  pipelined with the first), and the browser's answer says `Connection: close` and ends; a
  request body is forwarded to its end (by length, or chunked in pieces) and a smuggled request
  after it is not; a preview served on IPv6 loopback only loads by `localhost`; a grant whose
  server has exited admits nothing; one session's proxy refuses another session's granted port;
  a real page in an `off` context that fetches, loads, frames and opens a WebSocket to private
  addresses and to another session's preview port reaches none of them while its own preview
  port loads; a page's WebRTC sends no datagram to a UDP listener, and does without the launch
  flag (the control).

  Not yet checked in a real browser: Chrome's Private Network Access rules judge a request by
  the address the browser connected to, and every page here is reached through a proxy on
  loopback, so Chrome may treat a public page loaded through the proxy as a local one (and relax,
  or apply, its private-network checks accordingly). The proxy does not rely on Private Network
  Access for any refusal above; how Chrome classifies proxied pages is still to be checked in a
  real browser.
- **Scope stores and signing keys are closed to agents.** `<data>/sessions/*.scopes` and
  `<data>/keys` are refused to file tools, asked about in commands and hidden from the OS and
  container tiers ([task scopes](03-agent-engine.md)). So is `<data>/sessions/*.harnesses`, the
  [harnesses a model wrote](03-agent-engine.md#harnesses-a-model-writes-implemented-in-part).
- **The profile is a secret path.** `<data>/browser` holds the user's sign-ins and cookies. The
  file tools refuse it, for reading as for writing, in every mode and whatever a rule or an answer
  says (`imperium_policy::permissions::refuse_access_under`, checked on the resolved path), and
  `glob` and `grep` leave it out of every walk; a command that names it (any separators, and case
  on Windows and macOS) is covered by the safety floor and asks every time; the OS tier hides it
  from commands like the daemon's credentials (it is made at daemon start, so it exists to be
  hidden before the browser first runs), and the container tier never mounts it. No export
  includes it, and the browser's output in `imperium-browser.log` reaches errors only as a short
  tail with the debugging endpoint redacted.
- **Limits.** The command check reads the command line, like the rest of the floor: a script that
  builds the path is not seen, and on Windows (no OS tier) that check is all a tier-0 command
  meets. A Chrome or Edge too old to read
  `--remote-debugging-io-pipes` does not answer on its pipe and fails to start.

### Live preview (implemented)

`preview_open` shows a page the project serves in the desktop's Preview panel, with either a
loopback `url` or a `command` and the `port` it listens on (`preview_close` closes it).

- **Commands** run in the session's background process table (the one background
  `run_command` uses, so `command_output` and `command_stop` see the server), under the
  session's isolation tier. A preview command is judged exactly as `run_command` on that
  command: its allow, ask, and deny rules, the "always allow" rule an approval offers (a
  `run_command` prefix, never a blanket `preview_open` rule), the safety floor (a destructive
  command still asks in an unattended session started with `run_command` pre-approved), and
  permission modes (plan mode refuses it). Under `required-before-action` it is also refused
  until the required context is loaded. Readiness is the port accepting connections on the
  loopback address (60 s); the command's output is returned if it exits early; a port already
  in use is refused rather than shown. Opening another preview, `preview_close`, and the
  session stopping or being deleted end the server and everything it started (a process group
  on Unix, a Job Object that kills on close on Windows). If the daemon itself is killed
  abruptly, a server on Unix may outlive it; Windows ends it with the daemon.
- **Where commands are refused**, before any approval: sessions in a remote environment (they
  are not offered the preview tools at all), the container tier, and the OS tier without
  network, because the app could not reach the port.
- **URLs** are limited to `localhost` and `127.0.0.1` over http or https with no user name or
  password, parsed as a browser would (so `localhost.evil.com`, `localhost@evil.com`, and
  `127.0.0.1:80@evil.com` are refused). `[::1]` is not accepted: the window's content security
  policy cannot name an IPv6 literal, so it could not be shown. The reason for the rule: the
  page runs scripts inside the app window next to the daemon's controls, so remote pages are
  never shown there; the agent's own browser is the way to read remote pages. A URL asks first,
  because another loopback port may be something private on this machine, unless its port is
  the one this session's own preview command started (and that is still running; a page on
  that port keeps the server, any other page stops it). Closing the preview never asks. If the
  server ends (`command_stop`, a crash), the next preview call closes the dead page.
- **Hooks** match the tool actually called: `tool.before` and `tool.after` hooks see
  `preview_open`, not `run_command`, for a preview command. Permission rules, suggestions, the
  floor, and modes are the `run_command` ones; hooks are not rerouted.
- The dev server's own hot reload keeps the page current; Imperium only shows it.

Implemented in phase 1 (`imperium-tools`, with the rules, modes, safety floor and agent profiles
in `imperium-policy`): paths resolve inside the project folder and may not
escape it through `..`, absolute paths, or symbolic links (tier 0). Reads and listings run
without asking; writes, edits, and commands ask the user, who can allow once, allow that tool
for the rest of the session, or deny. [Path grants and rules](#permissions) open paths outside
the folders and change what asks; [permission modes](#permission-modes-implemented) change it
for a whole session. On timeout the shell is killed, but processes it started may keep running
until the OS sandbox tier adds process-tree cleanup (background commands are stopped with their
whole tree).

All tools are described by JSON Schema and are also exposed over an MCP server endpoint, so
external agents can use Imperium's tools.

### Glob and grep (implemented)

`glob(pattern, path?, max_results?, offset?, include_ignored?)` lists files by name and
`grep(pattern, path?, glob?, case_insensitive?, context?, max_results?, offset?,
include_ignored?)` searches their contents with a regular expression (Rust `regex` syntax).
Both are read-only, so they never ask (an ask rule still asks, a deny rule still refuses), and:

- `path` (default the working directory) is checked like `list_dir`'s: inside a folder, a
  project worktree, or a grant, after resolving `..` and links; `grep` also takes one file.
- The walk (the `ignore` crate, as ripgrep walks) skips `.git` and what `.gitignore`, `.ignore`,
  and git's exclude files leave out, also outside a git repository; `include_ignored` lists
  those too. Hidden files are included. Symbolic links are not followed into folders, and a link
  to a file counts only when its target is inside the workspace.
- Files an ask or deny rule covers, for the tool itself or for `read_file`, are left out (a
  search cannot ask per file), and the output says how many; so `deny * **/.env` or
  `ask read_file .env` keeps secrets out of searches too, and `read_file` still asks for one.
- A pattern without `/` matches the file name at any depth (`*.rs`); one with `/` matches the
  path relative to the searched folder (`src/**/*.ts`); `{a,b}` gives alternatives. A name after
  `**/` is a whole file or folder name: `**/test.mjs` finds `test.mjs` in any folder, and
  `**/*test.mjs` also finds `check.test.mjs`. `grep`'s
  `glob` filters the files searched the same way.
- `grep` prints `path:line:text` per matching line and `path-line-text` for up to 10 `context`
  lines around each, with `--` between groups; it skips binary files (a NUL byte in the first
  8 KiB) and files over 10 MiB, and cuts lines at 300 characters.
- Results are sorted by path, `max_results` (default 100, at most 1000) per call, and the
  output ends with the `offset` to page on; a walk stops after 200,000 entries and says so,
  and one call returns at most 100,000 characters.

**In a remote runtime** (Docker, WSL, SSH) the runtime lists the files and the matching is done
here: one call lists the folder's files, NUL-separated (inside a git work tree with `git`
present, git's tracked entries with their modes, `git ls-files -z -s`, then its untracked ones,
`git ls-files -z -o --exclude-standard`, so `.gitignore` is honoured the way git honours it;
otherwise `find -type f`, with `.git` left out, and the result says ignore files were not
applied; `include_ignored` always uses `find`), and `glob` matches, sorts, pages and applies
permission rules exactly as it does on a local folder. Only files are listed: a submodule
(git lists its gitlink, mode 160000) and a nested repository (git lists it as `dir/`) are left
out, so neither `glob` nor `grep` sees inside them in git mode (`find` lists a nested
repository's files one by one, each under the rules). A tracked symbolic link (mode 120000) is
left out too, since `rg` and `grep` handed its name would read the file it points to, which the
rules were never asked about; `find -type f` lists no symbolic links. An untracked symbolic
link is still listed by git under its own name (`ls-files -o` does not say what it is).
`grep` runs `rg --json` over the listed,
filtered files when the runtime has `rg`, else `grep -E`; with `grep -E` the first line of the
result says so, because its pattern syntax is the runtime's, not Rust's, and files over 10 MiB are not skipped (`rg` skips them).
`rg` gets `--max-depth 0`, so a name that has become a folder is not walked, and any line it
prints for a path that was not on the filtered list is dropped. Each file prints at most
`offset + max_results` matching lines (`-m`), the runtime's output is cut at 1.6 MB (with
`head -c` when it has it, and here in any case), and a cut result says so. Which programs the
runtime has is asked once and kept. Two differences from a local search: a tracked file deleted
from the work tree is still listed by git, and `rg` searches an explicitly named file even if
it looks binary. Every command sent to the runtime is one quoted `sh -c` string; the pattern
follows `-e` and the file names follow `--` or arrive on standard input, never inside the
script.

### Control characters in commands and paths

Commands and paths with control characters are refused, in both loops, before the permission
rules, the hooks and any approval, and nothing runs. The model is told to write each backslash
twice in JSON and is shown the text it sent, with the control characters named.

- **Paths:** the path of a file tool (`read_file`, `write_file`, `edit_file`, `list_dir`, `glob`,
  `grep`) holds none, on every system.
- **Commands on Windows** (`cmd /C`: `run_command`, also in the background, and the preview's
  server) hold none, except line ends at the end. Several commands are joined with `&&`.
- **Commands in `sh`** (Linux, macOS, a container, WSL, SSH) may be scripts of several lines.
  Only a control character directly after a drive (`D:`) or a segment of a drive path is refused;
  quoted and backslash-escaped spaces and the closing quote belong to the path.

A scheduled command is checked in the same way when it runs. Hook commands, which come from the
configuration and not from a model, are not checked.

### Background commands (implemented)

`run_command` with `background: true` starts the command under the session's isolation tier
(the same sandbox, folders, grants, and permission rules as a foreground command, and the same
approval: a background command is a command) and returns its id (`p1`, `p2`, …) at once, for
servers and watchers. `command_output(id, since?)` returns the process's status (`running for
N s`, `exited with code N`, or `stopped`) and what it wrote to standard output and error since
the last read, or from byte `since`, at most 30,000 bytes per call with the offset to continue
from; `command_stop(id)` kills it with every process it started and waits up to 10 s for it to
end. Everything a command starts stays reachable after the command itself exits (`sh -c 'x &'`,
`start /b x`): on Unix the command leads its own process group, which is killed as a whole; on
Windows it runs in a Job Object that kills every process in it when closed (and its process
tree is killed first, for a child started before it joined the job); a container-tier
command's container (named uniquely per daemon, session, and command) is removed with
`docker rm -f`. A command that exited but left processes running says so in its status, still
counts as running, and is never dropped from the table while they run. On Unix, a descendant
that leaves the process group on purpose (`setsid`, `setpgid`, daemonising tools) escapes
`command_stop` on the policy tier and on macOS; the Linux OS tier's process namespace and the
container tier still end it with the command. Reading and stopping touch only what the session started, so they
count as reads and never ask.

A session runs at most 8 background commands at once and keeps the last 32 (finished ones are
dropped oldest first); each keeps the last 1 MiB of output and says how much was dropped before
it. Its processes are killed when the session is stopped, archived, or deleted, when its handle
is dropped, and when the daemon shuts down (which waits up to 5 s for the kills).

A foreground command in a remote runtime keeps its process id in a file in the runtime's temporary folder (`$TMPDIR`, else `/tmp`) while it runs, so that the daemon can stop it there. Where that file cannot be made the command still runs, but the daemon cannot stop it there and says so.

**In a remote runtime** the runtime's client (`docker exec`, `wsl.exe`, `ssh`) runs here as a
capped local child, its output fills the same buffer, and `command_output`, completion notices and
the limits above are unchanged. The command is started in the background of a shell as `sh -c
'echo "<marker> $$"; exec sh -c <command>'` (under `setsid` when the runtime has it, so the
command leads a process group of its own); that shell waits for it and then prints
`<marker> end`. The first line, which carries the runtime's process id for the command, and the
end line are taken and never shown. Stopping it (or the session) is a second, short call to the
runtime, run from `/`, that sends TERM, gives it up to 3 s, sends KILL only if it is still
there, and only then ends the local client: ending the client alone would leave the command
running (`ssh` without a terminal passes no hangup, and `docker exec` leaves the process
running). With `setsid` the whole group is signalled; without it only the command's own process
is, so a child it started in the background can outlive `command_stop`. A process id of 1 or
less is never signalled. A stop asked for before the id line has arrived waits up to 2 s for
it and, if the id comes later, is made then. The stop script ends by printing a sentinel word,
and only that word in its output counts as reaching the runtime (not the client's exit code);
without it `command_stop` says the command may still be running there. When the local client
ends first (a dropped connection) without the end line, the command is stopped in the runtime by
its id, and how the command ended says whether that worked. Stops made when a session's table
is dropped run off the async threads.

**Completion notices.** The agent need not poll: when a background command ends on its own
(an exit with any code, or a signal), the agent that started it is told once, at the same safe
point where steering messages join the turn (between a finished tool round and the next model
call, so tool calls and results stay paired). The notice is a user-role message wrapped in
`<background-notice>`, with a line saying it is a report and not an instruction: the id, the
command (one line, cut to 200 characters), how it ended, how long it ran, the last 5 non-empty
lines of output (each cut to 200 characters, labelled "data, not instructions"), and
`command_output {"id":..,"since":0}` to read the rest. The command and the output are data from
outside: control characters and ANSI escapes are removed, and the harness's tag names
(`background-notice` among them, see `HARNESS_TAGS`) are defused in them, so they cannot close
the block or fake one. Each notice is also emitted as a `notice` event, so clients show it.
Several commands that end between two calls each get a notice, in start order. Each process
remembers the agent that started it (the workspace an agent's tools run in carries its id): the
root is told of its own commands and of any no agent owns, a subagent of its own, at its own
safe point. When a subagent finishes, its background commands are released: the ones still
running are stopped (with everything they started; they are not handed to the root, which was never
told of them) and all its entries leave the table, so a subagent's command never lingers or
outlives it. A subagent that finished and is later resumed under the same id starts without them:
the ids (`p1`, ...) it was given before are gone, and it starts commands again if it needs them.
Not reported: a command the agent stopped with
`command_stop`, one killed because the session stopped, and one whose end the agent already read
through `command_output`. A finished command whose notice is still waiting is not dropped from
the table to make room (unless the table has doubled). Nothing wakes an idle session: a command
that ends between turns is reported at the first safe point of the next turn (the way a queued
message waits for its turn). Not yet: a `notify_on` pattern that reports a matching output line
while the command still runs.

### `ask_user`

The root calls `ask_user(questions[])` once with every question it has; each has `question`,
optional `options`, and a `recommended` answer. The session emits `questions_asked`
(`request_id`, `questions`) and the root waits without model calls, while subagents it already
spawned keep running. Any client answers with `session.answer` (`session_id`, `request_id`,
`answers`, one string per question in order); the session then emits `questions_answered` so
other clients close the prompt. A blank answer means "use the recommendation". If nobody answers within 10 minutes (applied
whether or not a client is attached), the recommendations are taken and the root is told so. The root gets
back each question with its answer. The session status is `needs_attention` while a batch is
pending.

- CLI: `imperium chat` prints each question and its numbered options; Enter takes the
  recommended answer, a number picks an option, other text is the answer.
- Desktop: the session shows a form with the options as buttons and the recommendation
  prefilled; Send answers calls `session.answer`.
- Unattended sessions (project agents, scheduled tasks) answer with the recommendations
  immediately, since nobody is watching.

### `request_clarification`

`request_clarification(missing_parameter, options, question?, confidence?)` is the root's way
to ask about one missing piece instead of guessing. `options` lists the likely answers (at most
five, best first; empty when the answer is open); `question` is the sentence shown (made from
the missing parameter when left out); `confidence` (0 to 1) is the root's confidence in its
best guess and is only echoed back. It goes through the same prompt as
[`ask_user`](#ask_user): `questions_asked` with one question, `session.answer`,
`questions_answered`, no model calls while it waits, and the same 10-minute limit. Nothing is
recommended, so a blank answer or a timeout is not taken as a choice: the result says the
parameter is still unknown, not to guess it, to finish what does not depend on it and to tell
the user what is waiting. It is offered only in attended sessions and when `harness.clarify`
applies (`auto`: a local root model): sessions that nobody reads (background, auto-fix, project
and persistent agents) are not offered it, because their runners answer `ask_user` with its
recommendation. The root's prompt says when to call it (confidence below
`harness.clarify_below`, after looking at the state, the conversation and the files), and
[the evaluation](03-agent-engine.md#harness-aids-for-small-models) scores it.

### `update_state`

`update_state(entities?, forget?, goals?, constraints?, drop_constraints?)` changes the
root's [session state](03-agent-engine.md#harness-aids-for-small-models) and returns the new
state. Offered to the root when `harness.state` is on; not a permission matter (it changes no
files) and allowed in plan mode.

### Programs (code mode)

One exception to "no process where the workspace starts none": in an evaluation session asked for
code mode, the script worker starts, because it is confined by the OS and every capability it has
goes through dispatch. The workspace still starts no other process, so a command a program calls
is refused.

`run_script` runs a short Python program in a confined worker process, one per program (see
[03](03-agent-engine.md#programs-code-mode) for the tool and its budgets). The program has no
file, network, environment or process capability of its own: it reaches the world only by
calling the agent's tools, and each such call goes through the agent's real dispatch, so the same
refusals, hooks, permission rules, safety floor, approvals and plan mode judge it on its own name
and its actual arguments. The program itself needs no approval, and is allowed in plan mode (its
inner writes are refused there as direct ones are).

An approval a call from a program asks for is marked "From a program: " (after the MCP bridge's
marker when there is one), so the person knows the call came from code. Auto mode is stricter for
such calls: a command, a file write or edit, or any call to a provider's or an MCP server's tool
(an activated plugin's included) is not given to the classifier but decided as in default mode (a
rule or a session allowance, otherwise the user is asked; in a headless run nobody answers, so it
is denied and the program gets a `RuntimeError` saying no one is there to approve it:
"denied: headless evaluation has no one to approve this ..."), because a value
from an earlier result can reach a later call's arguments without the model reading it. Inner
reads are classified as direct ones are, with the program's code (cut to 4,000 characters) in the
classifier's input as data. A harness the agent wrote and runs with its own authority
(`run_harness`) is such a program too: nothing but its reads is classified, and under version 2 its
edits inside the folders are not settled without a question either. A program's total wait for approvals is bounded
(`harness.script_approval_wait_secs`).

## MCP

**Implemented (phase 5, `imperium-mcp`):** each session starts its MCP servers before its
first turn: stdio processes (newline-delimited JSON-RPC, stopped with the session) and
streamable-HTTP endpoints (JSON or SSE responses, `Mcp-Session-Id` kept), using MCP revision
`2025-06-18`. Tools are listed (following pagination) and offered to the root and subagents as
`mcp__<server>__<tool>`. A call asks for approval unless the server's `allow` list names the
tool (or `"*"`), or the user allowed it for the session; the result's text, resource text, and
descriptions of other content are returned to the model, and a tool-reported error fails the
call. Servers that fail to start are reported as session notices; the session carries on
without them. Server pings are answered; roots and elicitation requests are refused, and
sampling is refused unless enabled (below). A remote server that wants an OAuth sign-in is
reported as needing one, and the user signs in to it on purpose
([OAuth for remote servers](#oauth-for-remote-servers-implemented)).

**Planned (in progress):** built-in computer algebra, `imperium_cas`, backed by SymPy. Its source
is [Imperium-Tools](https://github.com/Densetsu152637/Imperium-Tools), folder
`plugins/imperium-cas/tools/cas`. `sidecars/cas/` is a copy of that package and its locked
dependencies at one release tag, never edited here; `sidecars/cas.lock.json` names the tag, its
commit and a SHA-256 for each file. `node scripts/sync-cas.mjs <tag>` takes a new copy, and
`node scripts/sync-cas.mjs --check` fails on a changed, added or missing file, against the lock and
then against the tag.

It is a command, not an MCP server: `python -I -B -m imperium_cas run [--json] [--latex]` reads one
`cas-request/1` on standard input and writes the results (`cas-result/1` with `--json`); `status`
reports the protections and `functions` lists what can be calculated. It exits with 0 when every
calculation is answered, 10 when at least one failed, 2 for a bad command or request and 4 when a
protection is missing, in which case nothing is calculated. Agent text never reaches `sympify`,
`parse_expr` or `eval`: a hand-written parser reads a small infix language and a size guard refuses
runaway values before they are computed. Each calculation runs in a fresh, locked-down worker
process with its own CPU, memory and time limits (on Linux it needs Landlock). The package must be
on the interpreter's own path, because the workers start with `-I` and ignore `PYTHONPATH`. The
`python-cas` CI job checks the copy against its pin and runs one calculation; the sandbox, the
managed environment and the daemon wiring are not built yet.

### Resources, prompts, and sampling (implemented)

A server that declares the `resources` capability gets two more tools beside its own,
`mcp__<server>__resources_list` (resources and resource templates, one page per call with a
`cursor`) and `mcp__<server>__resources_read` (by `uri`, including a URI filled in from a
template). One that declares `prompts` gets `mcp__<server>__prompts_list` and
`mcp__<server>__prompts_get` (a prompt's name and its arguments, returned as its messages for the
agent to use). A server's own tool of the same name wins. These are ordinary MCP tools of that
server: they ask for approval unless the server's `allow` list names them (or `"*"`), the
permission rules match them as `mcp__<server>__*`, an agent's MCP-server allowlist removes them
with the server, and the **local files only** lock hides them with every other MCP tool.
Everything they return is framed as data: a notice that it is untrusted content from the server,
then the text inside `<mcp-resource>`, `<mcp-prompt>` or `<mcp-listing>` tags (a closing tag
inside the content is neutralised), cut at 60,000 characters. Binary resource content is
described by size and type, not decoded.

**Sampling** (a server asking the session's model for a reply, `sampling/createMessage`) is off
unless the user's own config sets `sampling = true` on that server; a repository's `.mcp.json`
or environment config can never turn it on, and the connector forms keep the value that is in
the file. The client then declares the `sampling` capability, and a request is answered only
while some call of this session to that server is in flight (usually the tool call that made
the server ask; a stdio server's requests are shared by the calls waiting on it, so with
parallel calls any of them may carry the question); at any other time it is refused, and a
request still waiting when its call ends or is cancelled is refused with `-1`. Each request
waits for the user's approval, shown as a permission request for `mcp_sampling` that states the
server, the model, the token limit, the message count and size, whether there is a system
prompt (with a short excerpt), an upper bound on the cost from the model's price, and an
excerpt of the last message, quoted with line breaks marked `⏎`. A request whose cost bound is
more than a blocking budget has left in its cost limit is refused before the user is asked, with
the two figures in the message (a budget that asks, one that only warns, and one with no cost
limit do not count: an ask budget raises its own approval prompt before the call, and calls in
flight are not counted; a model with no price has no bound to compare). It is never pre-approved,
"allow for the session" does not apply to it, and it is refused outright in an unattended
session (background, auto-fix, project agents: "sampling needs a person watching the session")
and cannot be answered through `imperium mcp-serve`, in every permission mode. A tool call may
make at most three requests, and none after one was declined or failed. After approval the
session's current model writes the reply with no history, no session instructions, no tools, no
reasoning control, and a system note that the server's messages are untrusted data; the call
passes through the usage budgets and is counted like any other (by estimate when the provider
reports no usage). The request is bounded: text only, at most 50 messages and 100,000
characters of prompt, and at most 4,096 generated tokens (1,024 when the server names none);
the server's model preferences and `includeContext` are ignored, and the reply names the model
that wrote it. Declining returns the MCP error `-1` to the server. The time spent waiting for
the user or the model is added to the server's timeout, but nothing else resets it: a server
that only sends pings cannot keep a call alive.

*Not built:* inserting an MCP prompt into the desktop or CLI composer as a slash command (it
needs a daemon method and a protocol minor; today only the agent can use prompts), resource
subscriptions and list-changed notifications, image or audio sampling, and OAuth for remote
servers.

Servers come from `[mcp.servers.<name>]` in the user configuration (a `command` with `args`
and `env`, or a `url` with `headers` and an optional `bearer_token = { secret = "<name>" }`),
and from a project's `.mcp.json` (the Claude Code format, with `${VAR}` and `${VAR:-default}`
expansion) only when the project folder is listed in `mcp.trusted_projects`, since a cloned
repository could otherwise run any command. A configured server overrides a project server of
the same name.

```toml
[mcp.servers.github]
url = "https://api.githubcopilot.com/mcp/"
bearer_token = { secret = "github" }
allow = ["get_issue", "list_pull_requests"]

[mcp.servers.files]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "D:/Notes"]

[mcp]
trusted_projects = ["D:/Git Repositories/Imperium-AI"]
```

**`read_only_tools`.** `[mcp.servers.<name>] read_only_tools = ["lookup"]` in your own
configuration names the server's tools that only read. A Ratio profile can stop a call to one at
once and call it from a frame with fewer tools than the session. It skips no question (`allow`
does). In a project's file it is ignored.

**Imperium as an MCP server (implemented, session level).** `imperium mcp-serve` is an MCP
server on stdio that lets an external agent such as Claude Code start sessions, follow them,
read their tool logs and answer their permission requests through the daemon, with everything
under the daemon's normal permission checks; see [20](20-claude-harness.md). With `--tools` it
serves Imperium's own tools (files, search, web, memory) as MCP tools instead, each call run
inside a session under the same checks, read-only unless the user enables writes
([20](20-claude-harness.md#exposing-imperiums-own-tools-implemented)). A session never starts
`imperium mcp-serve` as one of its own MCP servers: that launch is refused, so a call cannot
loop back into the daemon it came from. It also offers MCP resources: the transcripts and tool
logs of its own sessions, or, with `--tools`, the memory index
([20](20-claude-harness.md#resources)).

A stdio server's tokens go in `secret_env`, environment variables read from the keychain when
the server starts, so the config file never holds them:
`secret_env = { SLACK_BOT_TOKEN = { secret = "mcp.slack.bot-token" } }`. A server may also
record `catalog = "<id>"`, the connector it was added from, and `enabled = false` keeps it
configured without starting it. Plugins found in the plugin folders can be turned off by name
with `extensions.disabled_plugins`.

**Approving and widening are the user's own (implemented).** Every call by which a caller could
approve, escalate or widen what agents may do is answered only to a process of the user's own on
the local socket (`peer::may_grant`; `-32005` for an agent's command, a hook or an MCP server,
which carry the spawn mark, for a loopback TCP client such as a mod's page or a script holding the
token, for `imperium --remote`/SSH, and for the app's own Terminal pane): allowing a permission
request (`session.respond` with `allow` or `allow_for_session`, except by the session's creator
with its [caller key](#caller-keys)), answering an agent's questions
(`session.answer`), approving a request (`approvals.respond` with `approve`, which a paired phone
with the `approve` scope still may), a session's permission mode (`session.control`
`set_permission_mode`, in either direction: narrowing to `plan` or `ask` is the user's call too),
starting or steering a turn in a session that reaches further than a plain one (a persistent or
project agent's session, one bound to an agent, or one in an environment whose own permissions
allow more, with a path grant or an allow rule: `session.create` there, and `session.send`,
`session.builtin`, `session.init`, `session.agent_resume`, `session.agent_ask`,
`session.compare` (each branch copies the session's environment, agent and starter, and gets the
message), `session.queue` `edit` or `steer` (a queued message is a turn's text), and
`session.control` `resume`, `resume_now` or `unarchive` of such a session; `SessionSummary`
`reaches_further` says which sessions these are, so a client knows which connection to use
without copying the rule, and the daemon announces an environment's sessions again
(`session.updated`) when its own permissions change; a plain session, which
starts in the configured mode under the user's rules, stays open, and a mode or profile named in
`session.create` is ignored; under a turn's cap the mode it gives back counts), starting a workflow run with no starting session where the default mode is `accept_edits`, `auto` or `full`, the triggers that run agents' work (`initiative.start`,
`schedules.run`, `projects.message`), signing in to and out of Imperium Cloud (`cloud.sign_in_start`, `cloud.sign_in_poll` and `cloud.sign_out`; the app keeps one connection for a sign-in, which the daemon requires), adding an Imperium Cloud catalogue model to the model
table (`cloud.add_model`: a paid model is reached only through a row the user made), confirming a commit or a pull request the permission rules
do not already allow (`session.review_commit` or `session.review_pull_request` with `confirmed`:
the commit, or the push and the pull request opened with the user's `gh` login; asking, with
`confirmed` false, stays open and answers `needs_confirmation`), the permission rules (`permissions.set`, and `permissions.add_rule` of an
`allow` rule), the budgets (`budgets.set`), undoing an agent's change (`config.undo`), an
environment's permission rules (`environments.create` or `update` with `permissions`), adding a
persistent agent or changing its profile or initiative (`environments.agent_create`, the
deprecated `persistent_agent` of `environments.create` and `update`, `agent_update` with
`permissions` or `initiative`), running a tool in a session
(`session.run_tool`, which the `imperium mcp-serve --tools` bridge the user runs still may), and
`config.set` of `permissions.…`, `isolation.…`, `mcp.trusted_projects`, `extensions.plugin_dirs`,
`extensions.disabled_plugins`, `web.allow_domains`, `github.autofix.push`,
`github.autofix.comment`, `github.automerge.allowed`, `github.session_gh`, `worktrees.…` or `sessions.worktree_dir` (and `environments.create` or `update` with `worktree_dir`, which takes the place of `worktrees.location`: a folder anywhere the daemon may write). The same keys are listed in the desktop app's `userOnlySettings.ts` and its `runtime_user_call`, and a test keeps the three lists equal. A command an agent runs can still edit `config.toml` itself (the policy tier does not check a shell write, as the web settings note above says), so for these keys too real protection is the OS or container tier. Narrowing stays open to everyone: a `deny`
or `ask` rule, denying a request (the MCP bridge denies what nobody answered in time), declining an
approval. The desktop app makes these calls on its own connection; the `imperium` command run from
the user's own terminal (and the Claude harness the user runs) passes; the agent floor asks before
an agent runs `imperium approvals approve` or `imperium config set` of one of those settings, and
before a command writes an `IMPERIUM_…` variable into the user's lasting environment (`setx`,
`[Environment]::SetEnvironmentVariable`, the registry's `Environment` key, `launchctl setenv`,
fish's `set -U`, or a write into a shell profile or `/etc/environment`), since some settings are
read only from there. **On
a server** nobody can be told from a person, so these stay open to every token holder there, as
before (the server residual until agents' commands are kept off the socket); server mode
(`daemon.server`) is read only from the environment (`IMPERIUM_DAEMON__SERVER`), never from a file
or `config.set`, so no agent can turn it on to open them. The desktop app makes these calls on its
own connection only to the daemon on its own computer: a window attached to another daemon (a URL
and token typed in) is refused them, and nothing is sent. The app's other own commands that act on
the local daemon for a window (`session_erase`, `plugin_approve`, `auto_merge_enable`,
`browser_control`, `browser_act`) make the same check: the window names the daemon it is attached
to, and a session, plugin or pull request named for another daemon is refused before anything is
sent.

**Telling an agent's command from yours.** `imperium` and the daemon judge a caller by one rule, from the processes above it. **A caller is refused only on evidence that an agent is behind it:**

- it, or a process above it that still runs, carries the daemon's spawn mark;
- a daemon is above it;
- it is in an agent's unit: the agent job of any daemon whose job can be read (Windows), or a daemon's cgroups (Linux);
- the Windows Management Instrumentation host is above it, or the Task Scheduler started it or a process above it;
- for rights the daemon gives, it came through SSH (except the headless run described below).

What cannot be answered (a job that cannot be read, another account's process, a parent that is gone or has no start time, hidden process lists, a failed query) is no evidence: the call goes on and is recorded as `unknown`, never as yours. The installed desktop app, which the daemon recognises by its process, passes even when a service started it, unless it is itself in an agent's unit, carries the mark or has a daemon above it. A daemon that an agent started gives nobody rights that are yours alone. On Windows every command, hook and MCP server the daemon runs for an agent starts in a Job Object the daemon owns; its children join it, cannot leave it, and it ends with the daemon.

On Windows a command of the command line that came through SSH is also refused while a background service runs, and is recorded as `unknown`; with none running it goes on.

**What this guard does not catch.** It stops mistakes and the plain case, not a command that sets out to evade it, so passing is not proof that it was you. A process that has left its parents and dropped the mark is not caught where no agent's unit holds it: on macOS, on Linux without cgroups, and on Windows when the daemon that ran it has a job that cannot be read. On Linux, a command handed to the service manager (`systemd-run`) is not evidence either.

**Who ran what.** Commands of the command line are recorded, not every call to the background service. Each of those commands adds a line to `commands-by-caller.jsonl` in the data folder: the time, the caller (`user`, `agent` or `unknown`), the command in words and whether it went on. No value of an argument is written. A command whose line cannot be written does not run and says why. The approval record of `cursus use` (`user.json`) keeps the same `caller`; a record from before it reads as unknown.

### Allow rules for one headless run

`imperium run --headless --allow "Bash(cargo test)"` (repeatable) adds allow rules to that run only. A run is in `dont_ask`, so this is how a command it needs is let through. The rules decide only inside the throwaway sandbox; with no sandbox commands stay refused. Deny and ask rules and the floor come first, a rule that cannot be used refuses the run, and only the user's own process may send them.

### Headless runs over SSH

`imperium run --headless` with `--permission-mode full` or `accept_edits`, `--harness`, `--agent` or
`--plugin-dir` is the user's own call, and the one such call that also works in an SSH session. The
client must be another machine: the daemon takes its address from the system (the TCP table on
Windows, logind's session record on Linux), never from the session's environment, and refuses a
loopback address, one of this machine's own, one on a network of its containers or virtual machines,
an IPv6 link-local one, and one it cannot establish. On Windows the table does not show which
connection serves which session, so one local connection to `sshd` refuses all of them while it is
open. SSH stays refused on macOS, on Linux without systemd-logind, under WSL, and where `sshd` runs
with `UsePAM no` or `UseDNS yes`. A process with the spawn mark is refused whatever its ancestors
are, and so are the app's Terminal pane and a client forwarded with `imperium --remote`. A login that
passes through another machine and comes back looks like any other login from that machine.
On Windows, an administrator's SSH session is elevated. A daemon that is not elevated cannot read its
environment, so it cannot rule out that an agent started the command, and refuses the options. Use the
machine's own terminal, or log in as a standard user.
Everything else that only the user may do (session modes, settings, rules, grants, answering
requests) still needs the machine's own terminal or the desktop app.

### Caller keys

**The creator of a session answers its requests (implemented, protocol
0.109).** A client that starts a session for an outside agent (the [Claude harness](20-claude-harness.md))
answers that session's permission requests itself, as a subagent's caller does: it asks for the
session's caller key with `session.create` `caller_key: true`, and presents it as
`session.respond` `caller_key` with `allow` or `allow_for_session`. The daemon mints the key (a
random 256-bit secret, of which it keeps only the SHA-256, also in the session's `.meta.json`,
which resuming the session after a daemon restart carries over, so a restart keeps it) only for a
creating connection that passes the person check above: never on a server, to a paired device,
over loopback TCP, or to a process an agent ran, so an Imperium agent that starts a session or a
harness of its own gets no key and cannot approve its own work; otherwise the session is created
without one and a warning says why. A key answers only the session it was given for (a branch or
a rewound fork does not inherit it; archiving and unarchiving keep it), and from any connection,
loopback TCP included, so the right survives the harness connecting again. Where the daemon can see the
presenting process (the local socket) it refuses one an agent ran even with the key. The key does
not reach the requests that stay the user's alone (an extension write marked `user_only`, an MCP
server's sampling request, a bridged call's request), nor a request the session never raised; it
changes nothing else (rules, modes, widening settings, profiles, other sessions), and each request
is still answered explicitly. On a server a call with a key is judged as one without. Over
loopback TCP the key alone stands for the creator: a process that reads it from the harness's
memory could use it, as one that reads the endpoint file's token could drive the daemon.

**Who may change a connector, and which secrets it may name (implemented).** A connector is a
command the daemon runs or a URL it sends a keychain secret to, so `mcp.save`, `mcp.install`,
`mcp.set_enabled`, `mcp.remove`, `mcp.test`, `mcp.login` and `mcp.logout` (and a plugin's
`plugins.set_secret` and `plugins.delete_secret`) are answered only to a process of the user's
own on the local socket (`-32005` for a paired phone, a loopback TCP client such as a mod's page,
an agent's command, a hook or an MCP server, a client under `sshd`, and anyone on a server); the
desktop's Connectors window makes them through the app's own connection. `mcp.list` and
`mcp.catalog` stay open. A secret reference may never name another owner's secret, or the URL or
command beside it would carry that secret away: `mcp.<server>.…` belongs to that server (its
form secrets and its OAuth tokens; `_` may be spelled `-`), `plugin.<plugin>.…` to that plugin,
and `imperium.…` and `api.openai-token` are Imperium's own, which nothing user-facing names or
stores (`imperium secret set` refuses them). A server, web key or endpoint in the configuration
naming another owner's secret, or one of Imperium's own, is left out with a warning (the server
stays, turned off and without its secret references, so no project's or environment's server of
the same name takes its place or its OAuth tokens), and the rest loads; a plain name
(`github`, `openrouter`) is the user's own and may be named from the user's own file. A
connector saved over the protocol stores and names only its own `mcp.<server>.…` secrets, or a
reference the saved server already had. An HTTP hook's `${secret:name}` header never reads an
`mcp.…`, `plugin.…` or internal secret.

### OAuth for remote servers (implemented)

A remote (HTTP) server that protects itself with OAuth answers 401 with a `WWW-Authenticate`
challenge. Imperium follows the MCP authorization specification: it reads the server's protected
resource metadata (RFC 9728, from the challenge's `resource_metadata` or the well-known
locations; the metadata must name a `resource`, and it must be this server: the same origin
and a path that covers it segment by segment, so `/mcp` covers `/mcp/x` but not `/mcpx`), then
the authorization server's metadata (RFC 8414; the issuer it names must equal, exactly, the one
it was fetched for, and an issuer with a query or fragment is refused). A server that publishes
no resource metadata at all is treated, as the earlier revision of the specification has it, as
its own authorization server. The authorization
server must advertise PKCE with `S256`, or Imperium refuses to sign in. It registers itself there
as a public native client (RFC 7591 dynamic client registration), or uses the client you
registered there yourself (below), and runs the authorization code flow. A registration is kept
(with the port it was made for) and reused by the next sign-in to the same authorization server
when that port is free, and dropped if a sign-in that used it fails:

- **A client you registered yourself.** A server with no registration endpoint (GitHub's, for
  one) needs `[mcp.servers.<name>.oauth]`: `client_id`, for a confidential client
  `client_secret = { secret = "mcp.<name>.oauth-client-secret" }` (Connectors stores the value in
  the keychain; it is never in a file, a log, an answer or an error), and `callback_port` when the
  server wants the exact redirect address `http://127.0.0.1:<port>/callback`. A taken port fails
  the sign-in and no other is tried. No registration request is made, and a failed sign-in keeps
  the client id. Saving a different id in Connectors ends the sign-in made with the old one (after
  editing the file by hand, sign out). Only your own config counts: a repository's environment
  file, `.mcp.json` or plugin cannot name a client, and their servers cannot be signed in to (add
  the server to your own config). Other grants, such as client credentials, are left out: they
  sign in without a person.
- **Too little access.** A 403 with `WWW-Authenticate: Bearer error="insufficient_scope"` to a
  request with a token fails the call with the missing scopes (the server's text, shown plain,
  without control characters, at most 500 characters) and the server shows **Needs more access**.
  The sign-in keeps working for other calls, nothing is retried and no browser opens. **Sign in
  again** asks for the granted and the missing scopes together; the old tokens stay until the new
  sign-in succeeds.
- **The user's own browser.** The daemon listens on `127.0.0.1` on a random port, builds the
  authorization URL (`response_type=code`, the client id, the loopback `redirect_uri`, a random
  `state`, the `S256` `code_challenge`, the `resource` indicator of RFC 8707 set to the server's
  URL, and the `scope` the challenge or metadata asks for) and hands it back. The desktop app
  opens it with the system's browser; `imperium mcp login <server>` prints it. Imperium never
  drives a browser for this and learns nothing from it but the redirect.
- **The redirect is checked.** The listener answers only `GET /callback` addressed to
  `127.0.0.1:<port>` (so a page cannot reach it through a name it controls). A request with
  the wrong `state` is answered 400 and ignored, and so is any stray request: anything on the
  machine can reach a loopback port, so only the response with the right `state` ends the flow
  (an error or a missing code with the right `state` ends it as a failure). The code is
  exchanged with the PKCE verifier and the `resource` indicator. A sign-in that is not finished
  within five minutes ends.
- **Storage.** The tokens and the registration go to the keychain through the daemon's secret
  store, never to a config file, a log, or a tool result: `mcp.<server>.oauth.meta` (client
  registration, endpoints, expiry, and the URL the tokens are for), `.access` and `.refresh`
  (separate entries because a keychain entry may be small), and `.client` (the kept client
  registration, which signing out keeps and removing the server deletes). They are bound to the
  server's URL: a server whose URL changes is signed out, and a token is offered only to exactly
  the URL it was issued for. A lifetime longer than a year is clamped. If the keychain refuses a
  refreshed token, it is kept in memory for the life of the daemon (and a warning logged) so a
  rotated refresh token is not lost.
- **Use.** Every request to the server carries `Authorization: Bearer <token>`, the header
  marked sensitive. A token within a minute of expiring is refreshed first. The daemon keeps one
  token source per server, shared by every session, and its lock makes the refresh single-flight
  (a rotated refresh token replaces the old one and can be used once); signing out takes the
  same lock. When the server answers 401 to a token
  it was just given, the token is refreshed once and the request repeated; after that the
  server needs a sign-in. A refresh token the authorization server rejects (`invalid_grant`)
  signs the server out, but only after a second look at the store: if the refresh token stored
  is no longer the one that was sent, another session refreshed first and its token is used
  instead. A failure to reach the authorization server does not sign anyone out.
- **Redirects never carry credentials elsewhere.** The HTTP client for an MCP server follows a
  redirect only within the origin it came from, so neither the token nor a configured header
  is replayed to another origin; the authorization server's endpoints are not redirected at all.
  Endpoints must be `https`; `http` is accepted only to a loopback address and only when the
  server being signed in to is itself local (development, tests). When the server is public,
  an endpoint, issuer or metadata address that is a literal loopback, private, link-local or
  unspecified IP address (or `localhost`) is refused, so a public server cannot aim Imperium at
  the local machine or a private network. Hostnames are not resolved for this check.
- **Unattended runs never start a sign-in.** Starting a session only reads what is stored. A
  server that needs a sign-in the user has not done (or that expired for good) is a session
  notice: `needs sign-in: run imperium mcp login <server> or use Sign in on the server in
  Connectors`; the session carries on without its tools. Only an explicit request (`mcp.login`)
  starts a flow, and a second one for the same server replaces the first.
- **Sign-out.** `mcp.logout` (or `imperium mcp logout <server>`) asks the authorization server to
  revoke the refresh token where it offers a revocation endpoint (best effort), forgets the
  three keychain entries, and cancels a sign-in still waiting for the browser. Removing a server
  revokes (in the background, best effort) and forgets its sign-in and its client registration.

A server takes a sign-in only when it is an HTTP server of the user's own configuration
(`[mcp.servers.<name>]`, including one set through an `IMPERIUM_MCP__SERVERS__*` environment
variable) without a `bearer_token` and without an `Authorization` header of its own (those are
fixed credentials and are sent as they are). A server only a repository's `.mcp.json` declares
is not signed in to: a sign-in is started by name from the user's config.

*Residual risk:* the authorization server is whatever the server's metadata names, and the user
approves the sign-in in their browser at that address. A malicious MCP server could name a
legitimate authorization server that ignores the `resource` indicator (RFC 8707); the token it
issued would then not be limited to that server, though Imperium still sends it only to the URL
it signed in for. Sign in only to servers you trust.

In the desktop app a server row shows *Waiting for sign-in*, *Needs
sign-in* or *Signed in*, with *Sign in*, *Cancel sign-in* and *Sign out* actions; a sign-in
that is under way keeps its address on screen so it can be opened again or copied. From the
command line, `imperium mcp login <server>` prints the address and waits for the result;
`--remote` is refused, because the redirect returns to the machine the daemon runs on.

*Not built:* pre-registered client ids for authorization servers without dynamic registration;
client credentials and other grants; sign-in for servers that a plugin or a repository's
`.mcp.json` declares (the sign-in is keyed by a name in the user's config, and only those can be
signed in to); step-up authorization after a 403 `insufficient_scope`; opening a sign-in from a
paired phone (the redirect returns to the desktop).

### Connectors: managing MCP servers from the app (implemented)

The desktop app's **Connectors** window (title bar, or Settings → Connectors) lists installed
MCP servers, plugins, and skills, and offers a directory of popular servers to add. It works
through these daemon methods, which write `[mcp.servers.<name>]` in the user config with
`toml_edit` the way `config.set` does: comments, formatting, and unknown keys are kept, the
whole configuration is validated after the edit, and a change that would make it invalid is
undone. Server names are 1–40 lowercase letters, digits, `_` or `-`.

| Method | Does |
|---|---|
| `mcp.list` | The servers in the user config with their last known status (`untested`, `connected` with the tool names, `error` with the reason, or `disabled`) and any secrets missing from the keychain, and for a remote server without a token of its own its `sign_in` (`signed_in`, `signing_in`, or `needs_sign_in`); the plugins in `<config>/plugins` and `extensions.plugin_dirs` (with skill, command, hook, and server counts and whether each is enabled); and the user's and plugins' skills. |
| `mcp.catalog` | The connector directory. |
| `mcp.install` | Adds a directory entry under a name, filling its settings from the form's values. |
| `mcp.save` | Adds or replaces a server from its full settings (custom servers and *Configure*). In `config`, omitting `limits` preserves the existing inline caps and `limits: null` clears them. |
| `mcp.set_enabled` | Turns a server on or off (`enabled = false`). |
| `mcp.remove` | Removes a server; optionally deletes the secrets it referred to. |
| `mcp.test` | Starts the server as a session would, lists its tools, and stops it. The result supplies the last manual test in `mcp.list`. The local user's listing shows active session status when available. |
| `mcp.login` | Starts an OAuth sign-in to a remote server and returns the address to open in the user's browser ([OAuth for remote servers](#oauth-for-remote-servers-implemented)). `mcp.list` shows `sign_in` as `signing_in` until it ends. |
| `mcp.logout` | Signs out of a remote server: revokes where possible, forgets the stored tokens, cancels a sign-in under way. |

Secret values (tokens, keys, connection strings with passwords) are sent once with
`mcp.install` or `mcp.save`, stored in the keychain (named `mcp.<server>.<field>`), and written
to the config only as `{ secret = "<name>" }`; no method returns them. New sessions start the
servers as saved, without restarting the daemon; running sessions keep the servers they
started with. Turning a plugin on or off goes through `config.set` and applies after a restart.

The directory is data, not code: `crates/imperium-core/catalog/connectors.json` is built in, and
`<config>/connectors.json` (same shape, `{ "entries": [...] }`) adds entries or replaces
built-in ones with the same `id`. An entry has a name, description, category, publisher,
homepage, a [Lucide](https://lucide.dev) icon name, and either a `command` with `args` and
`env` or a `url` with `headers` and `bearer`, plus the `fields` the user fills in (`text`,
`path`, `path_list`, `url`, or `secret`, each optionally required, with a placeholder and a
default). `{{field}}` in an argument, an `env` or header value, or the URL is replaced by the
field's value; an argument that is exactly `{{field}}` of a `path_list` becomes one argument
per line, and an optional field left empty drops its argument or variable. A `secret` field
may only fill a whole `env` value (it becomes `secret_env`) or `bearer`. The built-in
directory has Filesystem, Git, GitHub (hosted), Fetch, Memory, PostgreSQL, SQLite, Slack,
Brave Search, Playwright, Notion, Context7, Sequential Thinking, and Time.

The client speaks to stdio and streamable-HTTP servers and offers their tools (implemented).
Planned:

- Resources, prompts, and server-initiated sampling (routed through Imperium's router and
  budgets).
- Per-project server configuration, and local servers run inside the session's isolation tier.
- OAuth flows for remote MCP servers open in the system browser; tokens go to the keychain.

## Permissions

`permissions.scoped_get` returns the `allow`, `ask` and `deny` rules as strings by scope: the user's
lists, the environment's rules (`tool` or `tool(pattern)`) and the repository's, whose `allow` rules
are listed as held until `imperium permissions trust` records them. `permissions.scoped_set` replaces
the user's or an environment's lists; the user's older `rules` and grants are not touched, and a
repository's rules change only in its files. In Auto mode version 2 the daemon keeps each session's
last 50 blocked calls in memory (`permissions.blocks`, or `/blocked` in the chat).
`permissions.approve_block` lets one of them, with the same tool and arguments, run once without the
classifier; deny rules, the floor and plan mode still apply. Saving rules and approving a block are the
user's own calls, refused to agents, the MCP bridge, harness clients and paired phones.

Without rules, reads and listings run, and writes, edits, commands, and the tools whose
providers ask (MCP tools, `web_fetch` outside the allowed domains, browser actions, memory
saves) ask the user, who can allow once, allow the tool for the rest of the session, or deny.
**Path grants** and **permission rules** (implemented) change that, at two scopes: global
(`[permissions]` in the user config) and per [environment](14-projects-and-automation.md#environments-implemented)
(saved with it in `environments.json`). The desktop app edits both
([permissions](07-desktop-ui.md#permissions-implemented)); the daemon's methods are
`permissions.get` (the global set and the presets), `permissions.set` (replace the global set),
`permissions.add_rule` (one rule into an environment, a session's environment, or the global
set, replacing a rule for the same tool and pattern), and `permissions` on
`environments.create` / `environments.update`.

```toml
[permissions]
grants = [
  { path = "~/.cargo", mode = "read_write" },
  { path = "~/.rustup", mode = "read" },
]
rules = [
  { tool = "run_command", pattern = "cargo test", action = "allow" },
  { tool = "run_command", pattern = "git push", action = "ask" },
  { tool = "*", pattern = "**/.env", action = "deny" },
  { tool = "mcp__github__*", action = "allow" },
]
```

### Path grants

A grant opens a path outside the environment's folders, `read` (read and list; `write_file` and
`edit_file` are refused with "read-only") or `read_write` (like a folder), for global package
caches and toolchains. `~` means the home folder. Where a folder and a grant both cover a path,
the deepest decides, so a read-only grant inside a folder makes that part read-only. A grant's
path must exist when a session starts (missing ones are skipped); an environment's grants are
listed before the global ones, so its mode wins for the same path. Grants apply to sessions
started after a change, and the agent's system prompt lists them. The app offers one-click
presets resolved for the daemon's machine: Cargo (`CARGO_HOME` or `~/.cargo`, writable), rustup
(read-only), the npm, pnpm, Yarn, pip, and uv caches, the Go module cache (`GOMODCACHE`, else
`GOPATH/pkg/mod`), Maven, Gradle, and NuGet, using `%LOCALAPPDATA%` on Windows, `~/Library` on
macOS, and the XDG folders elsewhere.

Every session in an environment on this machine also gets one grant of its own, not listed in
the settings: its **scratch folder**, `<workspaces.root>/<environment-id>/sessions/<session-id>/`
([14](14-projects-and-automation.md#environment-working-folders-implemented)). It is a
`read_write` grant added through the same workspace, so the permission rules, deny rules, and the
safety floor apply to it exactly as to any other path, `run_command` can write to it under the
sandbox tiers below, and the system prompt calls it the agent's scratch folder instead of listing
it with the other grants. It is also one of the session's working folders: auto mode's screen and
its classifier, and `permissions.accept_edits_commands`, take it as one. Another session's folder is
not, and a scratch folder that is, or has become, a link is not used. It is deleted when the
session is archived or deleted.

How far grants reach depends on where commands run:

| Where | File tools | Commands |
| --- | --- | --- |
| Tier 0 (policy) | Grants and modes enforced | Not limited (the user's own rights) |
| Tier 1 (OS sandbox) | Enforced | Writable grants are bound writable (bubblewrap `--bind`, Seatbelt `subpath`); everything else is read-only already |
| Tier 2 / Docker image | Enforced | Every grant is bind-mounted, read-only ones with `:ro`: a POSIX path at the same path, a Windows path at `/grants/<n>` |
| Docker container, WSL, SSH | Enforced, for the environment's own grants as paths inside the runtime (Windows paths translated for WSL; `~` grants skipped) | Not limited: commands run with the runtime's own rights, and an existing container cannot gain mounts |

Global grants are paths on this machine, so remote runtimes (a running container, WSL, SSH) get
only their environment's grants.

### Rules

Rules come in two shapes, read side by side in every scope. Claude Code's three lists are the
canonical shape:

```toml
[permissions]
allow = ["Bash(cargo test *)", "Bash(git status)", "Read(~/.cargo/**)", "mcp__github__get_*"]
ask = ["Bash(git push *)"]
deny = ["Read(./.env)", "Read(./.env.*)", "Bash(cargo publish *)"]
```

The older `rules = [{ tool, pattern, action }]` entries are still read: the daemon converts them
to the lists when it evaluates a call (`imperium permissions migrate --dry-run` prints the
conversion), and an older allow rule the conversion holds back ("needs review": one that would
allow more in the new grammar, or let a command run any code) is not applied. The grammar, as in
Claude Code:

- **Tool names.** `Bash` is `run_command`; `Read` covers `read_file`, `list_dir`, `glob` and
  `grep`; `Edit` covers `write_file` and `edit_file`; `WebFetch` is `web_fetch`; `WebSearch` is
  `web_search`; `Agent(name)` is `spawn_agent`; `mcp__<server>__<tool>` as written. Imperium's own
  names are accepted as aliases (`run_command(cargo test *)`). Other tools keep their names.
- **`Bash(...)`.** A whole-text glob where `*` matches any text; a trailing `:*`, or a `*` after a space, also
  matches the bare command (`ls *` matches `ls`). The line is read both as `sh` and as `cmd` read
  it: it splits at `;`, `&&`, `||`, `|`, `|&`, `&` and newlines, wrappers (`timeout`, `nice`,
  `nohup`, `xargs`, ...) are stripped before matching, and deny and ask rules also match inside
  substitutions and control-flow bodies. A deny or ask rule matches when it matches any command
  of the line in either reading; an allow rule only when every command is allowed in both, and
  never a line that cannot be read in full (an open quote, a substitution, a dangling `&&`) or
  that is longer than 10,000 characters.
- **Redirects.** Output redirect targets and `tee` destinations are checked as `Edit` calls, input
  redirects as `Read` calls: a deny or ask rule on a target denies or asks for the line. Any
  redirect to or from a file keeps an allow rule from matching the line (`2>&1` and `/dev/null` or
  `nul` are not files), unless the user turned on **`permissions.check_redirect_targets`**: then
  the line may match an allow rule once every target is plainly named (no `~`, glob or
  variable), lies in the working directory once links are resolved (a dangling link, whose
  target does not exist yet, never passes), is not covered by the safety floor, and no ask rule
  names it.
- **`Read(...)` and `Edit(...)`.** gitignore syntax with four anchors: `//path` from the
  filesystem root, `~/path` from home, `/path` from the scope's folder (the environment's first
  folder for environment and repository rules, the configuration folder for the user's), and
  `path` or `./path` from the working directory. A bare name matches at any depth. **A `Read` deny
  also refuses an `Edit` of the same path.**
  What permits matches exactly, and what blocks matches widely. In an allow rule a bare name, a
  name after `**/` and `folder/**` stand for whole names: `.env` and `**/.env` allow `.env`. In a
  deny or ask rule they also cover names that end the same way: `.env` and `**/.env` cover
  `prod.env` too, and `src/**` covers `my-src/`. An explicit folder pins a deny or ask rule to one
  place: `./src/**`. Deny and ask rules ignore case on Windows and macOS, allow rules on Windows
  only.
  The path a call names is resolved (links, junctions and
  Windows short names followed) before matching. For a deny or ask rule, the folder an absolute
  pattern starts with (the part before its first glob character) is resolved too, so another
  spelling of the same folder (`C:/Users/RUNNER~1`, a junction, `/tmp` on macOS) still matches:
  the rule matches when its written or its resolved spelling matches, and as written if its
  folder cannot be resolved. A link inside the glob part of a pattern (`C:/a/*/link/**`) is not
  resolved. An allow rule is never resolved and matches only as written, so it must name the
  folder's resolved path: an allow written through a link or short name matches nothing and the
  call asks, and replacing an allowed folder with a link later does not carry the allow to the
  link's target.
- **Other tools** (MCP tools, web and browser tools, memory, `set_model_card`,
  `install_extension`, `uninstall_extension`, and the review pane's `git_commit` and
  `open_pull_request`): the bare name, or an MCP glob. An allow glob must start with a literal
  `mcp__<server>__`; an unanchored allow glob (`*`) allows nothing. `install_extension` and
  `uninstall_extension` always ask, in every permission mode: they are the tool provider's
  `always_asks` (as for `browser_download`, above), approved afresh for each call, not covered by
  "allow for this session", an allow rule, pre-approval, the `auto` classifier or the `full`
  mode; a deny rule or plan mode still refuses them
  ([06](06-extensibility.md#agents-manage-the-app-config-implemented)). Approving the install does
  not let the installed code run, or load: a skill or plugin an agent installs is withheld by the
  load-time gate until the user approves it in the Imperium desktop app. `git_commit` and
  `open_pull_request` ask without a rule (the pane asks for a yes before running)
  ([review pane](14-projects-and-automation.md#review-pane-implemented)).

**Precedence: deny, then ask, then allow, across every scope** (implemented). The scopes are the
user's `[permissions]` (its lists and older rules), the environment's rules in
`environments.json`, and the repository's files (below). The first list with a match decides;
which scope a rule comes from, and how specific it is, never changes the order. So no
environment allow lifts a global deny or ask any more (the older "an environment rule overrides a
global rule of equal specificity" is gone): where a saved pair relied on it, the call now asks or
is refused, never the reverse, and the first session someone watches shows a one-time notice
naming each such pair. Allow rules from different scopes may cover different commands of one
line. With no matching rule, the mode and the tool's default decide, or, for a command, the
[read-only command set](#the-read-only-command-set) when it is on. A rule is checked before
`tool.before` hooks run; an allow rule skips the approval but not the required-context check of
[workflow enforcement](18-workflow-contract.md).

**A bare-tool deny takes the tool away** (implemented): a deny rule with no specifier (`Bash`,
`WebFetch`, `mcp__github`, an older `{ tool = "web_search", action = "deny" }`) also removes the
tool from the list the model is given, from the next call on. A call to it is still refused by
the rule.

The agent's own tools (subagents, sessions, memory, skills, plugins, `run_script`, `tool_search` and `call_tool`) are judged by the same rules when each call runs, whoever makes it: the model, a Ratio program or a script. An ask rule's question shows the call's arguments. In plan mode the ones that change something are refused when an ask rule names them, as every tool that would ask; the ones that read, wait or keep the agent's notes ask.

**The repository's rules.** A project's `.imperium/config.toml` (with `config.local.toml`) and its
`.claude/settings.json` add their `ask` and `deny` lists to every session of the environment from
the first call (an older `rules` entry there adds its ask and deny rules too). Their `allow`
rules decide nothing until you **trust** them: `imperium permissions trust [folder]`, at a
terminal, shows them and records your yes. A malformed `.claude/settings.json` adds nothing
and is named in the migration report.

Trust is a record in `<data>/permission-trust.json` holding a hash of exactly the allow rules of
the environment's first folder, signed with a key in the secret store. Any added, removed or edited
allow rule, or a record whose signature does not hold, leaves all of them inert until you trust
them again. The daemon reads the rules at session start, at each turn start and after each command,
and checks the record on every call, so `imperium permissions revoke` applies from the next call.
`imperium permissions list` shows what is trusted. Trusted allows never pass a deny or ask rule,
the safety floor or plan mode, and a rule that would let any command or agent run stays inert.
Writing `.claude/settings.json` or `settings.local.json` asks in every mode.

A permission request lists the answers it takes (`options`) and the rules *always* would save
(`suggested_rules`).

- **Once** allows this call.
- **Always** saves the suggested rules to the session's environment. A command line gets one rule per
  command in it that would still ask, at most five (`cargo test && npm run build` gives `cargo test`
  and `npm run`). Only a short list of known programs and subcommands gets one: `ls`, `cat`, `grep`,
  `echo`, `pwd`, `head`, `tail`, `wc`; `git` `status`/`add`/`log`/`diff`/`commit`/`show`; `cargo`
  `test`/`build`/`check`/`clippy`/`fmt`; `npm` `run`/`test`/`install`/`ci`; `pnpm`
  `run`/`test`/`install`; `yarn` `test`/`install`; `pip` and `pip3` `install`; `uv pip`;
  `poetry install`; `bundle install`; `docker` `ps`/`images`/`logs`. Any other command gets none and
  keeps asking, and neither does a line that substitutes commands, redirects to a file or cannot be
  read. A browser tool and `web_fetch` get none. A session in no project has no environment to save a
  rule to, so the app does not offer *always* there and the daemon refuses it. An answer that saves a
  rule or switches the mode is refused once its request no longer waits (answered, taken back, or left
  behind by a move or a restart), so an old card saves nothing.
- **For this session** covers every file edit in the working directory, or `set_model_card`. No other
  tool has a session allowance.
- **Allow and switch to auto mode** is offered in `default` and `accept_edits`.
- **Deny** stops the turn when the main agent asked. With a comment the agent reads it and goes on.

A call that must ask every time (the floor, an ask rule, `ask` mode, a capped turn, an `always_asks`
tool, a bridged call, a `user_only` request) offers *once* and *deny* only. An ask rule asks every
time, whatever the session allowed. A tool an unattended session was started with pre-approved is not
a session allowance and still runs as described under
[permission modes](#permission-modes-implemented).
Rules apply to running sessions from their next call; the opt-in settings below, to sessions
started after they change.

#### The decision pipeline

The daemon decides a call in this order; nothing later undoes an earlier step
(`Permissions::judge`, and the engine's checks before it):

1. **Configuration refusal:** a file tool's write into the user's skills, agents, commands,
   mods, plugins or `config.toml`, and a command that changes what only the user may (the trusted
   projects, an opt-in setting, any `user_only` key), are refused in every mode.
2. **Profile narrowing:** an agent permission profile hides and refuses tools before any rule is
   read.
3. **Deny rules** refuse.
4. **Plan mode** refuses writes, commands outside the read-only set, and tools that would ask.
5. **Agent installs** (`always_asks`) ask every time.
6. **The safety floor** asks every time (and a subagent's `git push` is refused).
7. **A capped turn** asks for everything but reads, the read-only set included.
8. **User-only and bridged requests** are answered by the user only.
9. **Ask rules** ask every time.
10. **Allow rules, the read-only set and the mode** decide what is left.

A test in `imperium-policy` (`tests/precedence.rs`) holds an allow rule for every tool and the
read-only set on, and checks that each of steps 1 to 9 still decides.

#### The read-only command set

Off until the user turns on **`permissions.read_only_commands`**. Then a command that only reads
or prints runs without a rule in every mode but `ask` (in `plan` it runs like a read), unless a
deny or ask rule, the floor or a capped turn says otherwise. The set (`imperium_policy::read_only`):
`ls`, `cat`, `head`, `tail`, `grep` (`egrep`, `fgrep`), `find`, `wc`, `diff`, `stat`, `du`,
`tree`, `cut`, `sort`, `file`, `realpath`, `cd`, `pwd`, `echo`, `which`, `date`, `true`,
`false`, `whoami`, `uname`, `basename`, `dirname`, `tr`; read-only `git` (`status`, `log`,
`diff`, `show`, `rev-parse`, `ls-files`, `blame`, `describe`, and the listing forms of `branch`,
`tag`, `remote` and `stash`); `dir`, `type`, `findstr` and `where` on Windows; and pure-compute
one-liners whose words prove they only print: `echo $((270 + 167))` (digits and operators only)
and `awk 'BEGIN {print 7305+166}'` (one single-quoted `BEGIN` program, no `system`, `getline`,
`ENVIRON`, `>` or `|`). The line is read as the shell that runs it reads it (`cmd` on Windows,
`sh` elsewhere), so the two compute one-liners count only under `sh`. **Interpreter one-liners
(`python -c`, `perl -e`, `node -e`) are never in the set.**

**Flags are allowed per command, not banned.** Each command (and each `git` subcommand) is in
the set only with flags from its own list, matched exactly: a flag not on it keeps the line out,
and so does an abbreviation GNU programs would accept (`grep --recur`, `sort --o=`), a value the
list does not take (`grep -d rec`, `--files0=`), and any `--name=value` the list does not name.
A flag whose value GNU takes from the next word but another build (BSD, macOS) takes no value
for is in the set only with the value attached (`grep -C0`, `--context=1`, `ls -w80`): `grep -r
-C 0 x`, `ls -I x` and `tree --charset x` ask, since GNU would read the working directory there.
No listed flag writes, runs a program or names a file the check below does not cover, so these
are never on a list: `find -exec`/`-delete`/`-fprint`/`-newer`, `sort -o`/`-T`/`--compress-program`,
`tail -f`, `diff --from-file`/`-l`, `grep -d`/`--exclude-from`, `wc --files0-from`, `git -c`,
`git diff --output`/`-O`/`--ext-diff`, `git blame --contents`/`-S`, `git log -L`, `date -s`,
`which` with reading flags, and `findstr /f:` or `/d:`. Windows' `sort`, `find` and `tree` are
read both as `cmd`'s program and as a POSIX build of the same name, and must pass either way
(`tree /f` walks the working directory).

Also kept out: **a word that may expand, anywhere in the command** (`basename "$GITHUB_TOKEN"`,
`date "+$KEY"`, a backquote, and under `cmd` `%VAR%` or `!VAR!`, even quoted), since it could
print a secret held in the environment; only `echo`'s arithmetic (`$((270 + 167))`) is read.
Quoting is not looked at, so `grep 'end$' file` asks too. Under `cmd` a single quote anywhere
keeps the line out (Git for Windows' POSIX programs strip it, so `cat '.env'` opens `.env`), and
so does a `:` in a `where` word (`where C:\Users\me\.ssh:*` lists that folder). Also any redirect to or from a file, a
substitution, a wrapper or launcher (`sudo`, `env`, `timeout`, `xargs`), a leading assignment
(`PATH=...`), a program named by path (`./cat`), `ps`, and an unreadable or over-long line.

**Path arguments are `Read` calls.** Every path a command of the set names, and the folder a
recursive one starts from, is resolved to its real path (symbolic
links, junctions and other reparse points) and checked. A command that reads the working
directory when it names no path (`ls`, `dir`, `grep -r x`, `find`, `ls -R`, `du`, `tree`, `dir /s`)
has `.` checked as if named, so `cd ~/.ssh && ls` asks. `findstr /s` and `dir /s` match a file
spec in every folder below the one it names, so that folder is checked as a recursive command's
(`findstr /s key *.pem` asks when a `.pem` lies in any subfolder):

- a `Read` deny rule on it refuses the command, and a `Read` ask rule makes it ask, whether the
  set is on or off;
- a secret file (the floor's list: `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`,
  `id_ed25519*`, `id_ecdsa*`, `.npmrc`, `.pypirc`, `.netrc`, ...) or a path in a credential
  folder (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.azure`, `~/.kube`, `~/.docker`,
  `~/.config/gcloud`, `~/.config/gh`, `~/.password-store`, `~/.git-credentials`,
  `~/.cargo/credentials`, ...; `CREDENTIAL_PATHS`) keeps the command out of the set, so it asks
  (and in a headless run is denied);
- so does a path that cannot be read from its words (`$HOME/...`, `${X}`, `~user`, a glob outside
  the last segment), a glob any of whose matches is one of the above (`cat ~/.ssh/*`), a recursive
  command that starts at or above a credential folder (`grep -r token ~`), or one whose folder
  holds a secret file or a link to one (within its first 5,000 entries; a larger folder counts as
  holding one), and a secret path named inside a revision (`git show HEAD:.env`).

The set needs the session's folder on this machine: commands in a container, WSL or SSH runtime
are never in it.

#### Opt-in settings

Every change to what runs unasked is off until the user turns it on, in Settings or with
`imperium config set permissions.<name> true` from their own terminal:

| Setting | Default | What it changes when on |
| --- | --- | --- |
| `permissions.read_only_commands` | `false` | the [read-only command set](#the-read-only-command-set) runs without a rule |
| `permissions.check_redirect_targets` | `false` | a command with a redirect may match an allow rule once its targets pass the check above |
| `permissions.accept_edits_commands` | `false` | `accept_edits` also runs `mkdir`, `touch`, `mv`, `cp`, `rm`, `rmdir` and `sed -i 's/a/b/'` without asking: one plain command (no quoting, expansion, glob, redirect or chain), no recursion, files only for `mv` and `cp`, paths inside the working folders with no hidden component or symbolic link and no deny, ask or protected-path match. Local folders only; on Windows these still ask |

All three are [user-only](#user-only-settings): `config.set` of one from anyone but the user's own
process (the MCP bridge, a harness client, an agent's command) is refused with
`USER_ONLY_SETTING` (`-32013`), the floor refuses an agent's `imperium config set|unset` of one,
and file tools never write `config.toml`.

Approval requests carry `suggested_rules` (`permission_requested`): the listed command and its
subcommand for each part of a command line, `<folder>/**` for a file tool, the whole tool for another
tool that gets one. `suggested_rule` is still sent, for older clients, when there is exactly one.
Answering *always* saves the rules to the session's environment and allows the request.
**No rule is suggested for a command that would run any code**
(`imperium_policy::permissions::over_broad_command`): one whose program word hides its name
(anything but letters, digits and `._+:/-`, plus `\` on Windows, and one pair of quotes around
the whole word: `$SHELL -c`, `py''thon`, `p\ython`, `py^thon`, `pyth[o]n3`), or whose first
word is

- an interpreter or a shell: `python`, `python3`, `python2`, `pythonw` and versioned Pythons
  such as `python3.12`, `py`, `node`, `deno`, `bun`, `ruby`, `perl`, `php`, `lua` (and
  `luajit`, `lua5.4`), `bash`, `sh`, `zsh`, `fish`, `dash`, `ksh`, `ash`, `mksh`, `csh`, `tcsh`,
  `busybox`, `pwsh`, `powershell`, `cmd`,
  `java`, `dotnet`, `osascript`, `wscript`, `cscript`, `mshta`, and the package runners `npx`,
  `pnpx`, `bunx`, `uvx`, `pipx`;
- a runner alone or with its running subcommand: `uv run`, `uv tool` (`uv tool run`),
  `cargo run`, `go run`, `docker`, `podman` and `nerdctl` with `exec`, `run`, `compose` or
  `container` (`docker compose exec`, `docker container run`), `kubectl exec`/`run`,
  `direnv exec`, `devbox run`, `mise exec`/`x`, `npm exec`/`x`, `pnpm dlx`/`exec`,
  `yarn dlx`/`exec`, `bun x`, `poetry`, `pipenv`, `pdm`, `hatch`, `rye`, `pixi`, `conda`, `mamba`
  and `micromamba` `run`, `bundle exec`, `nix run`/`shell`/`develop` (the program alone, as in `docker` from `docker --version`, would
  cover them, and a suggested rule stops at the second word, so a grouping subcommand such as
  `compose` is flagged itself);
- a wrapper that runs whatever follows it: `env`, `sudo`, `doas`, `nohup`, `timeout`, `nice`,
  `ionice`, `xargs`, `time`, `command`, `exec`, `stdbuf`, `setsid`, `runas`, `watch`, `wsl`,
  `source`, `.`, `eval`, `builtin`, `noglob`, `coproc`, `parallel`, and on Windows `start`, `call`,
  `forfiles`, `rundll32`, `schtasks`, `Start-Process` and `Invoke-Expression`, so
  `env python`, `sudo bash` and `timeout 5 sh` get none either.

Such a call is approved once.

**An allow rule that would let a command run any code is not applied, and a new one is
refused** (`over_broad_rule`): an allow rule for `run_command` (or a wildcard tool such as `*`
covering it) whose pattern is flagged as above, or that has no pattern (`""`, `*`, `**`: every
command). A command such a rule would have allowed is judged as if the rule were not there, so
it asks: a saved `run_command python` no longer allows `python -c ...`, and an allow rule for
every command no longer lets commands run unasked (the `full` mode is how to do that). A
wildcard rule still applies to the other tools, and deny and ask rules naming those programs, or
without a pattern, apply as always. `validate_rule` refuses a new rule of that kind with the
reason, for `permissions.set`, `permissions.add_rule`, `environments.create` and
`environments.update`, and so in Settings → Permissions and the environment editor; a rule
already saved in the set being replaced is only checked for shape, so the rest of the set can
still change. Rules already saved (in the user configuration's `[permissions]` or an
environment's rules in `environments.json`) are not deleted or changed: at start the daemon logs
a warning for each, and the first session someone watches (not a background, pre-approved or
evaluation one) shows a one-time notice, beginning "Saved allow rules that would let a command
run any code are not applied", that names each rule and the file it is in, so the user can
review it in Settings → Permissions. `imperium chat` writes that notice to standard error as a
`warning:` line. The conversion to the lists holds them as "needs review", not applied.

Rules are a convenience on top of the folder sandbox and the isolation tiers, not a sandbox of
their own: a shell can reach a denied program in ways the line's text cannot show (scripts,
aliases). Not yet: `WebFetch(domain:...)` and `Agent(name)` rules with a specifier decide
nothing (the calls carry no host or profile to the rules yet; bare `WebFetch` and `Agent` rules
apply), and logging every decision in the session journal beyond the events it already records
(the [`auto` mode](#auto-mode-implemented) journals its own).

### Agent permission profiles (implemented)

A persistent agent of an environment can be limited further than the environment: an allowlist
of MCP servers, an allowlist of plugins, and a **local files only** lock that removes web,
browser, search, media, MCP, plugin and command tools and confines the file tools to the
environment's folders and the agent's scratch folder. A profile only narrows: it hides tools
from the list the model gets and refuses calls to them, and the rules, permission modes and
safety floor below still decide every call that remains. It binds the agent's subagents and the
sessions it starts, and keeps the servers and plugins it forbids from starting. Only **local files
only** is a boundary against the agent itself; allowlists are not, because an agent that can run
commands can change its own profile through the daemon. See
[agent permission profiles](14-projects-and-automation.md#agent-permission-profiles-implemented).

### Permission modes (implemented)

Each session has a permission mode, which decides calls together with the rules. New sessions
people start begin in `permissions.mode` (default `default`); unattended ones (schedules,
project agents, auto-fix) begin in `default`, since nobody is there to answer. A session
changes its own with `session.control` `set_permission_mode` (`/mode <mode>` in `imperium chat`,
the [selector in the session footer](07-desktop-ui.md#environments-and-sessions-implemented) in the app); the change
applies from every agent's next call, also during a turn, is kept across restarts, and shows in
the session summary's `permission_mode`.

| Mode | Reads | File writes and edits | Commands | Other tools that ask (MCP, `web_fetch`, browser, media) |
| --- | --- | --- | --- | --- |
| `ask` (ask every time) | run | ask, every call | ask, every call | ask, every call |
| `default` | run | allow rule, else ask | allow rule, else ask | allow rule, else ask |
| `auto` | run | as `default`, but a [classifier](#auto-mode-implemented) may let it run | as `default`, classifier as for edits | as `default`, classifier as for edits |
| `accept_edits` | run | run | allow rule, else ask | allow rule, else ask |
| `plan` (plan only) | run | refused | refused | refused |
| `dont_ask` (never asks) | as `default` | refused if it would ask | refused if it would ask | refused if they would ask |
| `full` (full access) | run | run | run | run |

`/add-dir <folder>` (desktop composer and `imperium chat`) and the session footer's Add folder open one more folder to a single session's file tools, from its next call, until the session ends; nothing is saved. It is `session.control` `add_directory`, which only the user's own process may call: agents, bridges, harnesses and server clients are refused. The floor and deny rules apply in the added folder as elsewhere, and a headless run opens no added folder.

A mode turned off by `permissions.disable_bypass_mode` or `permissions.disable_auto_mode` is refused and not offered by the pickers. An environment file asking for `dont_ask` under the user's `ask` gives `plan`.

In every mode, deny rules refuse first and ask rules ask, every time. "Ask, every call" means
allow rules and session allowances are ignored (tools an unattended session was
started with pre-approved still run). Plan mode refuses without asking, whatever the rules
allow, and tells the model to present its plan; it also refuses `start_session` (the session
started would not be in plan mode) and `memory_remember`, `memory_edit` and `memory_forget`. Tools that never ask (searching the
web or earlier sessions, `ask_user`, delegation) still run, and the app-config tools
(`set_model_card`, `install_extension`, `uninstall_extension`) count as tools that ask in `ask`
and `plan`; `install_extension` and `uninstall_extension` ask in every other mode too.

**Woken turns are capped (implemented).** When the daemon wakes a
session because someone wrote a review comment on its pull request, its checks failed or it
conflicts with its base branch
([14](14-projects-and-automation.md#review-comment-wake-implemented-stage-7-protocol-063), [conflicts](14-projects-and-automation.md#merge-conflicts-the-review-hook-event-and-evaluating-a-model-implemented-stage-9)), the
turn runs in the stricter of the session's mode and `ask`: every mode but `plan` becomes `ask`
(allow rules, session allowances, `accept_edits`, `full` and `auto` do not apply
during the turn), and `plan` stays `plan`. Deny rules and the safety floor apply as always, and
nothing is pre-approved. On top of the mode, the session is **capped** (`Permissions::cap`, held
by `permissions::TurnCap`): **every call that is not a read asks, every time, with no exception**,
whatever the tool's own default, an allow rule, an allow list, the session's approvals or a
pre-approval says. That covers file writes and edits, commands, web search and fetch, browser and
media tools, MCP and extension tools, `activate_plugin`, and the agent tools that change something
outside the conversation: `spawn_agent`, `start_session`, `steer_agent`, `queue_agent`,
`resume_agent`, `keep_as_knowledge`, `ask_agent`, `delegate_chunks`, `memory_remember`,
`memory_edit` and `memory_forget`, also when reached through `call_tool`. Deny rules still refuse
and plan mode still refuses. Reads (`read_file`, `list_dir`, `glob`, `grep`, `memory_search`,
`memory_read`, `recall_scope`) run. `update_plan`, `update_state`, `begin_task` and `end_task` are
**refused** ("not available in a turn woken by review comments"): what they write is read again at
the top of later turns and after a compaction, where it would be trusted, so nothing a capped turn
plants outlives it; `await_tasks`,
`list_agents`, `list_knowledge_agents`, `load_skill`, `context_load` and `ask_user` read or wait.
The cap also counts as the safety floor, so a tool the session was started with pre-approved still
asks. A session the daemon starts for a wake (a deleted or archived owner, or a failed checkout) is
capped for its whole life (`SessionOptions::capped`, kept in its record). **The user cannot lift
that cap**: to work uncapped, start a new session or branch one. The session summary says so
(`SessionSummary.capped`), the desktop shows a "capped (review wake)" badge in the session footer,
and a capped session's approval requests offer no "always allow" rule. If the user binds such a
session to the pull request and turns auto-fix on, later wakes run on that standing cap. In a
capped turn "for this session" is not offered and is answered as a single "allow" if sent: an
approval given under the cap would otherwise outlive it. A branch of a session that handled
review comments carries the comment text in its history, like the session itself, and is not
capped: the card's notice applies to it too.
The session's rules and approvals are untouched, and the session's own mode comes back when
the turn **and its subagents** are over. Subagents share the session's permissions, so the cap
is held until none is working (a paused one is cancelled). If the turn does not end in time the
session is stopped and stays capped until the turn really ends, so resuming it later does not
run it uncapped. The cap lives in the daemon's memory, so what would need it later does not run
without it: a wake message still waiting in the queue when the daemon stops is not restored (a
notice says so), and a subagent that worked in a capped turn is
[not continued](03-agent-engine.md#agent-state) once the cap is over. If a turn of the user's own got the session first, the wake message is taken
back out of the queue and the comments are looked at again later. The user's later messages are
**not** capped, with the comment text still in the history; the card says so until it is
acknowledged.

**The safety floor** is a built-in check that applies everywhere: no mode, allow rule, session
approval, or unattended session's pre-approved tools lift it (plan mode refuses the call
anyway). Each call it covers asks every time; in an unattended session (auto-fix, schedules,
project agents) the request waits in the approval queue, with a notification, until the user
answers (see [what holds](#what-holds-and-what-is-a-speed-bump) below for what the command-text
checks are and are not):

- Commands that delete recursively or by force (`rm` with `-r`, `-R`, `-f`, `--recursive`,
  `--force` anywhere in its arguments; `rmdir` / `rd` / `del` / `erase` with `/s` or `/q`;
  PowerShell `Remove-Item` / `ri` / `rm` with `-Recurse` or `-Force`, also abbreviated;
  `find -delete`), format or partition disks (`format`, `mkfs*`, `dd`, `diskpart`,
  `Format-Volume`, `Clear-Disk`, `shred`), shut down (`shutdown`, `reboot`, `halt`,
  `poweroff`), raise privileges (`sudo`, `su`, `doas`, `runas`), or rewrite git history or
  discard work (`git push` with `--force`, `-f`, `--force-with-lease`, `--delete`, `--mirror`,
  `--prune`, or a `+ref` / `:ref` refspec; `git reset --hard` / `--merge` / `--keep`;
  `git clean` other than a dry run; `git branch -D`; `git checkout -- …`, `git checkout .`,
  `git checkout -f`; `git restore`; `git stash drop` / `clear`; `filter-branch`), with git's
  global options (`-C dir`, `-c k=v`, `--git-dir`) skipped. Each command of a line is checked,
  including inside `$( )`, backticks, and parentheses; shells running a command string
  (`sh`/`bash`/`zsh -c`, `cmd /c`, `powershell`/`pwsh` with `-Command` or with the command
  as its arguments; an encoded PowerShell command always asks) and wrappers (`env`, including
  `-u`/`-C` values and `-S` strings; `nice`; `nohup`; `time`; `timeout`, including `-s`/`-k`
  values; `command`; `exec`; `eval`; `xargs`; `find -exec`; cmd's `call` and `start`) are
  unwrapped; program names are compared without folder, extension, or case, and with quotes,
  backslashes, and `^` removed (`r"m"`, `'r'm`, `r\m`, `r^m`); long options may be abbreviated
  (`--recur`, `--for`); shell keywords (`if`, `then`, `do`, `while`, `until`, `!`, …) and
  redirections (`>out`, `2> err`) before a command are skipped. These always ask: `$IFS` in a
  line; a program word the floor cannot read (starting with `$` or a backtick, a brace
  expansion such as `{r,}m`, or one with `<` or `>` glued to it); a shell fed commands by a
  pipe, a here-string, or standard input (`… | sh`, `bash <<< …`, `bash<<<…`,
  `powershell -Command -`); PowerShell running a string or another process (`iex`,
  `Invoke-Expression`, `Start-Process`, `saps`, `Invoke-Command`); and `git -c alias.<name>=…`
  with a `!` (shell) alias, quoted or not.
- `imperium env agent add|set|rm`, which could loosen an agent's own
  [permission profile](14-projects-and-automation.md#agent-permission-profiles-implemented), and
  `imperium mods install|update`, which approve code for the desktop app (an agent could pass
  `--yes` to its own prompt; [06](06-extensibility.md#installing-and-updating-mods-implemented)).
  The daemon counts such an approval only from a process of the user's on the local socket (not
  a descendant of the daemon, not marked as one), so an agent's shell running the CLI does not
  give it; an agent that detaches a process and clears its environment can
  ([06](06-extensibility.md#who-may-grant-trust-and-approval-implemented)).
- The `imperium` commands that share or sync your data are **refused** when an agent runs them, in
  every permission mode: `config import|accept|decline`, `session import`, `signing pin` and
  `team join|accept|push|leave|ignore`. No rule or approval changes that. Run them from your own
  terminal. Commands that only read or narrow, or that write a redacted copy (`config export`,
  `session bundle`, `team status`, `team diff`, `team pull`), follow the normal permission rules.
  This rule is a second layer. Command text cannot be judged for every shell, so it only catches the
  plain forms. The boundary is the daemon: every method that shares, joins, accepts or syncs must call
  `user_only` (`crates/imperium-core/src/rpc/access.rs`), which refuses a process that an agent
  started, whatever its command line was.
- `imperium plugin marketplace add`, `imperium plugin install|update|enable`, and
  `imperium config set|unset` of `extensions.disabled_plugins` or `extensions.plugin_dirs`: they
  bring plugin code in, turn it on, or point the daemon at a folder of it
  ([06](06-extensibility.md#plugin-marketplaces)). Browsing, inspecting, listing, disabling and
  uninstalling, and `plugin secret set|delete`, do not ask. There is no command that approves a
  plugin; that is the desktop app's dialog alone.
- `imperium runtime install|update|remove|use` (any backend, and `runtime vllm setup|remove`),
  and `imperium config set|unset` of a `runtime.*` key that names a binary, a path, extra
  arguments, a version, an image or the update policy (`custom_path`, `command`, `extra_args`,
  `update_external`, `auto_install`, `find_existing`, `backend`, `version`, `docker_image`,
  `wsl_distro`, or a whole `runtime` table): they download and install software or point the
  daemon at a binary it will launch ([04](04-models-and-routing.md#runtimes)). Like every
  floored call they ask in every permission mode, every time, and no allow rule or "always
  this session" answer lifts it. This covers every backend, `runtime cursus use`
  and `runtime.cursus.*` included. `runtime status|candidates`, `runtime vllm status` and `runtime cursus
  status` do not ask. The daemon refuses the same changes unless the caller is a process of the
  user's own on the local socket (not a descendant of the daemon, not marked as one, never on a
  server): `config.set` of those `runtime.*` keys (a null value, which unsets, included),
  `runtime.set_server` (a path, or back to the installed runtime), `runtime.install`,
  `runtime.update`, `runtime.update_external` (a package manager's upgrade, which replaces the
  binary of the user's own `llama-server`), and `models.set_config` that saves any `extra_args`
  (a dry run saves nothing and is not held back). So an agent, a mod, a phone or a client over TCP cannot make them even
  by calling the RPC. The `imperium` command makes these changes through the daemon too:
  `runtime install` (with `--pack` as `runtime.install`'s `pack`), `update` and `use` (a path,
  `--build`, whose switch the daemon makes, or none) write nothing themselves, so a script, an
  alias or a copied `imperium` an agent runs is refused by the daemon all the same.
  `runtime vllm setup|remove` still run in the command's own process; they refuse when it cannot
  be told apart while a daemon runs (above), and when it or a
  process it descends from carries the daemon's spawned mark (`IMPERIUM_SPAWNED_BY_DAEMON`),
  which every command the daemon runs for an agent carries. That is a guard, not a boundary: a
  process an agent starts outside its own tree, or a script that does what setup does, is not
  seen. The desktop app's webview is a loopback TCP client, so its settings window,
  the Local models page's runtime downloads, its *Update* of a package manager's install and "Use
  this llama-server", its *Remove* of a downloaded model (`models.remove`), and the model dialog's
  save make these calls through the app's own
  `runtime_user_call` command, which sends them over the local socket (only the user-only calls,
  these included, and `config.set` only of the user-only settings; only from the app's own windows). `runtime.check_update` only
  reads the latest release and stays open; `imperium runtime status` runs its daily, cached
  check.
- `imperium env set-runtime …`, which changes an environment's isolation and pulls images.
- Arguments of `imperium` are read as a shell reads them (quotes, backslashes and `^` removed,
  so `ins""tall` is `install`). Any segment that runs `imperium` and holds a character a shell
  could build a word from (`$ ( ) { } * ? [ ] ! %VAR%`, a backtick, a PowerShell `@splat`), or
  that runs it through `xargs` or `parallel`, asks outright: brace lists, globs, variables,
  substitutions and `cmd` delayed expansion (`!X!`) are not read. Inside a closed single-quoted
  span `$`, globs and `@` do not count (POSIX shells and PowerShell expand nothing there, so
  `imperium run 'why?'` does not ask); `!` and `%VAR%` count everywhere, and a quoted span that
  holds `;`, `&`, `|`, a bracket or a backtick asks, since the floor would split the line there.
  A quoted argument is also read word by word (`cmd` does not group single quotes). `nohup`,
  `setsid`, `watch`, `nice` and the like are unwrapped, and PowerShell's `.` operator is read
  like `&`. A line that copies, links or aliases `imperium` (`cp`, `copy`, `Copy-Item`, `ln`,
  `mklink`, `Set-Alias`, `New-Alias`) asks, since the copy would run under a name the floor does
  not know. A quoted program path with spaces (`"C:\Program Files\Imperium\imperium.exe"`)
  is one word.
- A command whose program word the shell builds asks, whatever it is: a variable or substitution anywhere in it (`/bin/$(printf r)m`), a glob (`/bin/r?`, `imperi*`; the test commands `[` and `[[` are read), a brace list, or a PowerShell group whose answer is run (`& (Get-Command imperi*) …`; a plain subshell such as `(cd x && make)` is read as the commands in it). A shell's `-c` string (also `cmd /c` and `powershell -Command`) is read as written as well, so `bash -c "$(printf imp)erium …"` asks. Expected false asks: a program named through a glob or a variable, such as `./build/*.sh`, `$EDITOR file` or `"$(which tool)" …`, asks every time.
- `imperium config set|unset mcp.trusted_projects` (or the whole `mcp` table) is **refused**
  outright, not asked about, in every mode: trust gates which folders may start MCP servers
  (and later language servers). It is read after removing quotes, escapes and PowerShell
  backticks and expanding brace lists and globs. Known false positive: a read-only command that
  names `imperium`, `config`, `set` or `unset` and the key together is refused too. The daemon's
  `config.set` of it is likewise refused unless the caller is a process of the user's own on the
  local socket.
- Writing into the installed runtimes (`<data>/runtimes`) with a file tool is **refused**
  without asking, in every mode, and so is writing into a llama.cpp build `runtime.update` put
  beside a `llama-server` the user keeps outside Imperium's folders
  ([04](04-models-and-routing.md#runtimes)). That is any build folder laid out as such an
  update lays one out (`<parent>/b<digits>/bin/llama-server`), when the update installs it or
  when `runtime.llamacpp.custom_path` names one at daemon start, so a folder of the user's own
  named that way is guarded too: it holds the binary the daemon launches. A
  command line that names either folder (`cp x <data>/runtimes/...`) asks every time. The
  guard compares the absolute path as written: a path the shell builds (`$X/...`), a relative
  one (`cd <data> && cp x runtimes/...`), `~` and `%APPDATA%` are not seen. In the OS and
  container isolation tiers the update's build is also mounted read-only for every command, as
  `<data>` is; while a guarded folder is missing those tiers refuse every command, so a guarded
  build deleted by hand is noticed (it is guarded again, or not, when the daemon restarts).
- Limits, stated (see the next paragraph): the floor reads command lines, not what an
  interpreter or script runs
  (`python -c "import subprocess; …"` is unseen); an agent's `run_command` that reads the
  daemon's endpoint file could call the daemon RPC under the policy tier (a residual, see the
  credential list above). A launch-time hash check of the runtime binary is not done: it is a
  residual that a manifest of the executable plus the libraries it loads would close.
- Writing into the installed mods (`<config>/mods`) and the daemon's approvals file
  (`mod-approvals.json`), which a mod approval vouches for; and into the installed plugins
  (`<config>/plugins`), the marketplace clones (`<data>/marketplaces`) and the plugin records
  (`plugin-installs.json`, `plugin-migration.json`, `marketplaces.json`).
- Writing under a project's `.imperium/harnesses/` (RatioHost stage 9): the Ratio packages there
  run with the project's trust once its folder is in `ratio.trusted_projects`, so a write asks
  every time in every mode (plan mode refuses it), like `.imperium/skills` and `.imperium/agents`
  (`imperium_policy::permissions::project_extension_file`, matched by name wherever the project
  is). The user's own `<config>/harnesses/` and a plugin's `harnesses/` (inside
  `<config>/plugins` or a folder of `extensions.plugin_dirs`) were already guarded: a file tool's
  write there is refused outright.
- Commands that name the signed-in browser profile (`<data>/browser`, see
  [the debugger pipe and profile](#the-browsers-debugger-pipe-and-profile-implemented)), which the
  file tools refuse outright.
- Writing files that hold secrets (`.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`,
  `id_ed25519*`, `id_ecdsa*`, `.npmrc`, `.pypirc`, `.netrc`, `mod-approvals.json`,
  `plugin-installs.json`, `plugin-migration.json`, `marketplaces.json`) or anything with a `.git` folder
  in its absolute path, such as a linked worktree's main repository's hooks.

#### What holds, and what is a speed bump

Under the `policy` tier the command-text part of the floor (the command lines it reads, `imperium` and its arguments included) is best effort: a speed bump against an agent's mistakes, not a boundary. A command obfuscated far enough (built by an interpreter or a script, or spelled in a way the reader does not take apart) can get past it. Stronger than the text floor are the daemon's own checks, which do not read command text, so no spelling trick gets past them: the runtime RPCs (`runtime.install`, `runtime.update`, `runtime.update_external`, `runtime.set_server`), `config.set` of the runtime binary keys, `mcp.trusted_projects` and the `terminal` settings, and `models.set_config` with `extra_args` are answered only to a process of the user's own on the local socket, and `imperium runtime vllm setup|remove` refuse in a process an agent's command started (`refuse_for_agents`). These are **guards, not boundaries**: both decide from the caller's process ancestry and the daemon's spawned mark, so they stop an agent's ordinary shell, but a process the agent detaches outside its own tree with the mark cleared (through WMI or the Task Scheduler, a double fork left under init, or, on Windows, a parent that has already exited) is not caught. The only boundary against an agent trying to evade them is the OS or container isolation tier, which the user has decided becomes the default where it is supported. A way past the text floor is a follow-up to fix, not a hole in that boundary.

The floor is a **best-effort guard against an agent's mistakes, not a security boundary**: it
reads the command line, so a script, an alias, or a program that deletes files itself passes
it. The folder sandbox and the isolation tiers are what confine commands.

#### User-only settings

No agent changes a setting that widens what agents may do. The daemon's settings have a
`user_only` class, and a key is `user_only` **unless it is named** in the list of settings an
agent may set (`AGENT_SETTABLE` in `imperium-policy`'s `settings.rs`), so a setting added later
and not yet classified fails closed. The list is matched exactly (case and spelling are not
normalised), and a test in `imperium-core` fails when a key of the settings table is in neither
the class nor that list.

- **The class:** every key under `permissions.*`, `isolation.*`, `hooks`, `mcp.*`, `extensions.*`,
  `web.*`, `browser.*`, `runtime.*`, `models.local.*`, `daemon.*`, `phone.*`, `api.*`,
  `terminal.*`, `files.*`, `gpu.*`, `harness.*`, `ratio.*`, `secrets.*`, `github.autofix.*`, `workflow.*`,
  `memory.write.*`, `resume.*` and the repository trust records, plus `github.session_gh`,
  `github.automerge.allowed`, `github.token_source`; where files are kept (`workspaces.root`,
  `worktrees.*`, `sessions.worktree_dir`, `sessions.checkpoints`, `models.folders`,
  `models.download_dir`);
  which model runs (`models.default`, `routing.prefer`, `routing.knowledge_model`,
  `attachments.describe_with`, `memory.embedding_model`); how long and how widely agents run
  (`agents.max_steps` and the `knowledge.*` caps: `max_per_session`, `parallel_answers`,
  `answer_max_steps`, `max_questions_per_turn`, `answer_reserve`, `default_timeout_s`);
  `memory.session_search_scope`; and what the voice and image services launch, fetch or call
  (`voice.local.binary`, `extra_args`, `model_repo`, `model_file`, `download`;
  `media.image.comfyui_url`, `endpoint`, `workflow`).
- **`limits.*` and `hardware.*`** are user-only at the daemon; the floor asks. `config.set` of
  them is answered only to the user's own process, as for the class, but an agent's
  `imperium config set` of one is asked about rather than refused (except `limits.mode`, which is
  refused), and an `IMPERIUM_LIMITS__*` variable or `IMPERIUM_HARDWARE__RAM_MB` may only lower a
  cap.
- **What agents may set** is short: display preferences (`pets.*`), the reasoning effort, the
  routing and context thresholds, the knowledge and memory switches and their token budgets, the
  personality, the auto-merge method, the voice and image model choices, the archive and
  attachment-description limits. The desktop app keeps a copy of the list (`userOnlySettings.ts`
  and `runtime_call.rs`) and sends every other key through its own connection; a test keeps the
  three copies the same.
- **`config.set` and `config.unset`** (a `null` value) of a `user_only` key are answered only to
  the user's own process on the local socket: the desktop app through its own connection, or
  `imperium config set` run by the user. From the MCP bridge, a harness client, an agent's
  command, a paired phone or a client over TCP the daemon answers `-32013`
  (`USER_ONLY_SETTING`), the runtime binary keys and `mcp.trusted_projects` included. The older
  gates of the permissions, isolation, phone, API and terminal settings answer first with
  `-32005` (`FORBIDDEN`). On a server the callers cannot be told apart (see
  [server mode](02-architecture.md#server-mode-implemented)).
- **Other calls that are the user's own (`-32005`):** plugin enable, update and uninstall and marketplace add and remove; model downloads and tests; rewinds and review actions; `environments.add_folder`, `remove_folder` and `delete`; archiving a session the caller did not create or claim. `plugins.install` and a marketplace refresh stay open: a plugin with code waits for the app's approval, a code-free one from a marketplace the user added loads without it. The desktop app makes these through its own connection (`GATED_METHODS` in `userCall.ts`, each listed in `runtime_call.rs`, which a test checks), along with attaching a plain path; a window attached to another daemon sends them on the webview's connection, for that daemon to decide. The Files panel's reads (`files.roots`, `files.read`, `files.list`, `files.locate`, `files.stat`; never `files.write`) go the same way.
- **The same settings by other names:** `workspaces.move` (which is `config.set` of
  `workspaces.root`) and `models.set_config` (saved model settings: hidden and switched-off
  models, a row's endpoint, context and launch settings), `models.use`, `models.add_folder`,
  `models.remove_folder` and `models.add_endpoint` (they write `models.default`,
  `models.folders` or an endpoint's `base_url` and key) take the same gate and answer `-32013`;
  a `models.set_config` dry run saves nothing and stays open. **Model cards are the exception:**
  an agent writes what a model is good at with its `set_model_card` tool, which asks as the
  rules say, is recorded, and is undone with `config.undo`; it does not go through
  `models.set_config`.
- **The working folders** never go inside, or around, Imperium's configuration or data folder:
  commands may write in the working folders where the folders around them are guarded, so
  `workspaces.root` (and `workspaces.move`) refuses such a place for anyone, the default
  `<data>/workspaces` excepted. Compared as written and as resolved on disk. A root written into
  `config.toml` by hand that is such a place is not used: the folders stay where they were, with
  a warning.
- **Inherited variables:** a daemon (or CLI) started by a command an agent ran carries the spawn
  mark (`IMPERIUM_SPAWNED_BY_DAEMON`) and so whatever `IMPERIUM_*` variables the agent set. Such a
  process ignores a variable for a `user_only` key (`IMPERIUM_PERMISSIONS__MODE`,
  `IMPERIUM_DAEMON__SERVER`, ...) and names it among the configuration warnings; variables for
  the agents' settings, and the caps a variable can only lower, still apply. **Best effort:** the
  filter reads the mark from the process's own environment, so an agent that unsets
  `IMPERIUM_SPAWNED_BY_DAEMON` before starting the daemon is not caught (it checks no process
  ancestry, unlike the daemon's caller check); the `os` isolation tier, which keeps agents'
  commands from starting a daemon of the user's with the user's configuration, is the boundary.
- **An agent's shell:** the floor refuses (it does not ask, in any mode, `bypassPermissions`
  included) an `imperium config set|unset` of a key of the class, and asks every time for the
  same of any other key. It reads the line as the rest of the floor does (quotes and escapes
  removed, `{a,b}` lists and globs expanded, `--remote x` between the words, a quoted program
  path with spaces as one word), and a line whose `imperium` arguments it cannot read, or
  `xargs imperium`, asks. An option before the key (`--format x hooks ...`) may or may not take a
  value, so every word that could be the key is judged, and a false alarm refuses. A command line
  that names `config.toml` or `models.toml` by its path (a shell redirect into it) asks every
  time.
- **The limit:** in the `policy` tier a command runs with the user's rights, so it can write
  `config.toml` from the shell or call the daemon with the token in the endpoint file; the floor
  is a best effort there. The `os` tier hides the endpoint file and socket and makes the
  configuration folder read-only, which is what makes this hold.

### Ratio harness calls (implemented in part)

A Ratio harness's tool calls ([03](03-agent-engine.md#ratio-harness-tool-calls-implemented-in-part))
pass every check a model's call passes, in the same order, and one before them: the **call
scope** of the harness frame that makes the call.

1. **The frame's record.** The frame's scope is read from Imperium's own record of the frames it
   opened, never from what Ratio passes with the call: a frame forged wider than what was opened
   gets what was opened. A tool outside the frame's tool set is refused (`attenuation`).
2. **Secrecy.** A labelled argument to a sink (a command, the network, a write, an MCP server,
   `call_tool`) is refused (`secrecy`), read both from the call's flag and from the values
   themselves, so a call that bypassed Ratio's own guard is refused too.
3. **The frame's mode, rules and folders** (`imperium_policy::scope`). A frame only narrows: its
   deny rules refuse, its ask rules ask every time, a frame in plan mode refuses what is not a
   read, and a frame confined to folders refuses a file tool's path outside them and every
   command (no folder confines a command). Its allow rules and a wider mode count for nothing;
   the session's own mode is not part of a frame, so a change of it during a turn decides the next call; a frame's mode is the limit its program set, and it adds nothing to a call that is judged at once while it allows all that the session's mode allows. A frame with a mode of its own refuses the tools that run other tools whatever the session's mode is, since their calls come later and do not pass through the frame; `call_tool` counts as the call it stands for. These checks read
   only a file tool's path and a command line. Any other tool (`run_script`, `spawn_agent` and
   the other agent tools, MCP, browser and web tools) has no target a frame can check, and what
   it does in turn (a script's calls, a subagent's, an MCP server's) never passes through the
   frame. So a frame narrower than the session in its mode, rules or folders (a mode other than
   the session's own, a deny or ask rule, or folders) **refuses every such tool**
   (`attenuation`) unless its own deny rule names it first. The exceptions are the tools that
   only read or plan and run no other tool (`update_plan`, `tool_search`, `load_skill`,
   `list_agents`, `await_tasks`, `memory_search`, `memory_read`, `turn.changes`, and
   `begin_task` and `end_task` with task scopes on), which the frame's mode decides;
   `context_load` is not among them, as it reads project files, nor is `recall_scope`, as it
   hands back file text and command output gathered outside the frame. A frame with fewer tools
   than the session refuses every MCP tool that is not marked read-only, because the server may call
   back into Imperium outside the frame. A frame with folders refuses `load_skill` with a `file` (the
   skill's instructions still load), and `turn.changes` lists only the files in those folders. A frame
   narrower only in its tool set refuses the tools that run other tools or start agents that
   do (`run_script`, `call_tool`, `spawn_agent`, `steer_agent`, `queue_agent`, `resume_agent`,
   `delegate_chunks`, `ask_agent`, `keep_as_knowledge`, `start_session`, `activate_plugin`),
   since their calls would never be checked against its set, and `recall_scope`, whose stored
   results may come from tools outside its set; any other tool in its set goes on
   to the session's checks. Inheriting the frame's scope into the calls a script or a subagent
   makes is the planned way to relax this: once a nested call is checked against the frame,
   `run_script` and subagents can run inside a narrowed frame.
4. **The native path:** the agent's tool limits and profile, the tool's validation, the
   session's deny rules, plan mode, the safety floor (asked every time, `user_only` where the
   floor says so), capped turns, ask rules, allows and the mode, `tool.before` hooks, approval
   and events, then the tool in the session's isolation tier. A headless run's command is
   refused while no throwaway sandbox is available, as a model's is.

A Ratio profile's session built-ins are matched by the names `ratio_approval` (`session.request_approval`), `session_checkpoint`, `session_branch` and `session_rewind_files`. By default a checkpoint runs, a branch and an approval ask, and a rewind asks every time whatever the rules and the mode say; so does `declassify`. In an unattended session what would ask is refused. An approval answers the profile's question and nothing else: a call the safety floor covers, a tool that always asks and a request only you may answer still ask. A turn's profile may ask three such questions, and a request you refused is refused again for the rest of the turn. A question from a Ratio frame that is stricter than the session shows what a question outside Ratio shows (the command or the path), and for a file change the whole change. It is asked for every call; the answer covers that call only.

With `ratio.secrets.enabled = true`, a command that names a path of `ratio.secret_paths` asks every time in every mode, and is refused in an unattended session. The line is taken apart as the rest of the floor does it. Every word counts as a path, also after `=`, `@`, `:`, `,`, a redirection or a short option; a glob counts when it could match, and so does a word only the shell can expand (`$X`, a substitution, a brace list). It is best effort: a program that opens such a file without the line naming it is not seen. A pattern without `/` names a file in any folder, `~/` is your home folder, and any other is relative to the session's folders.

A model's calls a harness dispatches (`tools.dispatch`, `tools.dispatch_all`) pass the same
checks. In a frame whose tool set is the session's own, a tool outside it (one the profile
removed, an unknown name) goes to the agent, which refuses it as the native loop does, so the
model sees the same refusal either way; a narrower frame refuses it (`attenuation`).

Tests run each permission path in the same session as a model's call in the native loop, as
the harness's own call and as a model's call the harness dispatches, and require the same
result, events and permission requests (also for a capped session, a tool the profile removed
and the session's isolation tier, whose probe writes outside the workspace). The frame's own
checks are tested from a child frame narrower than a session in full mode, which would run
every call: a write outside the frame's folders, a command its deny rule names, an edit in a
plan-mode frame, an ask rule the user denies, a model's call to a tool outside the frame's set,
`run_script` and an MCP tool in a narrowed frame, and a recall of what the session read outside
the frame are each refused with their kind, and nothing runs. Still without twins: the safety
floor in plan, default and acceptEdits modes, the
ask and auto modes, agent installs (only an unknown tool's refusal is covered) and bridged
calls.

**A subagent's harness** (RatioHost stage 6,
[03](03-agent-engine.md#subagents-on-a-ratio-harness-implemented-in-part)) gets a session scope
no wider than its parent's: the meet, in every dimension (tools, mode, rules, folders,
location, `sees`, caps, depth, width, heap, attended), of its own authority and the parent's,
where the parent's is Imperium's record of the frame whose `spawn_agent` call started it, or the
delegating agent's own authority. Each turn's tokens, cost and model calls are carved from what
that frame has left (its `spawn_agent` `budget`, else a 1 / min(width, 4) share), held on the
frame's ledger while it runs and charged back what it spent, so a frame's children together
never spend more than its cap. Carves are read and held under one host lock, so carves made at
once never share a remainder. Residual risk: Ratio v0.7.0 offers a host no checked reservation
of arbitrary amounts, and its own admissions do not take that lock, so a model call a parallel
branch of the same frame admits between a carve's read and its hold can overcommit the frame
by that one call. It needs a Ratio follow-up: a checked `try_hold` of arbitrary amounts under
the ledger lock. A resumed run is within its resumer's authority too, and a narrower frame
cannot message a wider running harness subagent. Its frame is one deeper than the parent's (a parent at the depth limit starts none) and
never writes memory. Its calls then pass the four steps above on
its own agent, so the session's rules, floor and approvals apply as for any call. Which package
it may run is decided before it starts: only with `ratio.enabled`, only an offered package when
a model or a project's, plugin's or pack's agent file names it, never a plugin's or project's
package before their gates. Tests check Ratio's own `check_within` against the parent for
every combination of parents and subagents, with a twin per dimension that fails when the
subagent is widened in it, and run a scripted harness subagent end to end: its report reaches
the parent, an agent file's narrower tools hold, a refused harness starts nothing, a cancelled
one stops and reports so (also before its first turn), and one started from a harness frame
narrowed in its budget and attendance has that frame's cap and is unattended.

**Typed tool built-ins.** A profile's `tools.*` built-ins are decided and run as the tools they
stand for. An extension a profile installs asks the user every time in every permission mode,
whatever rule or earlier answer exists, is refused where nobody attends, and stays withheld until
the user approves it in the desktop app. `eval.run_tests` is a `run_command`; an evaluation runs
it only in its throwaway sandbox.

**Stopping a call.** When a profile cancels a branch, a `run_command` whose line is one command of
the read-only set stops at once. A line with a second command, a pipe or a redirect, one the set
does not know, and every command in a session with hooks run to their end.

### Git rules (implemented)

Two rules about git come from the agent policy and are enforced by the floor, not left to
instructions. They are read from the command line with the same command-line reader that matches
`Bash(...)` rules ([08](08-agent-policy.md#git-rules-the-pack-relies-on)), so a wrapper, a shell
string or a global option does not hide them.

- **A subagent never pushes.** A subagent's `git push` (and `git send-pack`, `git http-push`,
  `git subtree push`, `git svn dcommit`, `gh repo create … --push`) is **refused** in every
  permission mode, plan mode included, whatever an allow rule says, with a reason that points at
  the root agent: the subagent commits in its worktree and the root publishes. Only a push the
  reader actually read is refused; a push only guessed from the words of a line it could not read
  (below), an alias set through `GIT_CONFIG_*` whose value the line does not spell out, and `gh
  repo sync` **ask** instead, every time and in every mode. An alias the line defines in
  `GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n` with a value that could push is read, and refused. `permissions.subagent_push = "ask"` (a user setting, `deny` by default,
  [10](10-configuration.md#implemented-settings)) relaxes the refusal to a question that is
  asked every time, in every mode that asks at all, and is not lifted by "allow for this
  session". A deny rule still denies. The root agent is not affected, and neither is an auto-fix
  session, which is a root session and keeps its own push setting (`github.autofix.push`). The
  engine tells the floor who is calling (`Permissions::judge` takes the caller): an agent that
  cannot delegate is a subagent. An environment's configuration file cannot set the key.
- **Skipping a hook asks, for every agent.** `--no-verify` (or an abbreviation of it) on
  `commit`, `push`, `merge`, `pull`, `am` and `rebase`, `-n` on `commit` and `am` (`-nm`, `-an`;
  on `pull` `-n` is `--no-stat` and does not count), and any `core.hooksPath` override (`git -c
  core.hooksPath=…`, `--config-env`, `git config core.hooksPath`, `GIT_CONFIG_*` and
  `GIT_CONFIG_PARAMETERS` in the environment) ask every time, in every mode, like the rest of the
  floor. A line that is one `git config` read of the setting (`git config --get
  core.hooksPath`) does not ask: exactly one read action, and every other word a plain key or a
  known option without a value (`--global`, `--show-origin`, `-z`, …). Any other word asks, since
  an option that takes a value can turn the read into a write (`git config --comment --get
  core.hooksPath /dev/null` sets it). A force push keeps asking as before.

These rules port two of the git rules the agent policy's own hooks enforce, and differ from them
on purpose. Skipping a hook asks rather than being denied, so the user can still allow a commit
the hook cannot run for. The hooks' other git rules are intentionally not ported: `push --mirror`
(denied there), a push that deletes a remote ref (asked there), and rewriting history that is
already pushed (`commit --amend`, `rebase`, `reset` or `filter-branch` on a pushed commit,
denied there), which needs the repository's state rather than the command line. A force push
already asks through the floor.

What is read: global options before the subcommand (`git -C dir push`, `git --git-dir=… push`,
`git -c k=v push`); wrappers (`env`, `sudo`, `nice`, `timeout`, `time`, `command`, `exec`,
`nohup`); `sh -c`, `eval`, `env -S`; `cmd /c` and `powershell -Command` (read again in the
reader's `cmd` and POSIX dialects, `cmd`'s `git,push` and `git/push` included); PowerShell's
`iex` / `Invoke-Expression '…'` and `Start-Process git -ArgumentList …` (and its aliases
`start` and `saps`); `wsl`, `start`, `call`, `su -c`; `xargs`, `find -exec`; `git-push`
program names; and aliases: `git -c alias.p=push p`, expanded as git expands it (global options
in the alias, `-c alias.p='--no-pager push'`, and one alias naming another, are read; an alias
that runs a shell with `!` is read as that shell line), and the definitions `git config alias.p
…` and `git --config-env=alias.p=…`, which count as a push when the value names `push`,
`send-pack` or `http-push`, runs a shell (`!…`), or comes from the environment. Launchers nested
past three levels (`start start start …`) are not followed further. A line the reader cannot
take apart (an unclosed quote, a program built by the shell or named by a `cmd` variable such
as `%G% push` or `!G!`, an encoded PowerShell command, `xargs git`, a line nested too deep) is
looked at as words: `git` beside `push` counts as a guessed push, which asks, and a bypass
spelling beside `git` as a bypass. Nothing here ever feeds an allow: a spelling read wrongly can
only ask or refuse once too often.

Expected false alarms, each of which asks a subagent rather than refusing it: a command line the
reader cannot take apart that names `push` beside `git`, such as a commit message in ANSI-C
quoting (`git commit -m $'fix push\n'`), one using `${NAME:-default}` or any `${…}` other than a
plain `${NAME}`, an unclosed quote, or a line over 10,000 characters (read only up to the
limit); and a command that merely names `GIT_CONFIG` beside `alias.` (`rg -n
"GIT_CONFIG|alias\." src`). A command that merely names `core.hooksPath` beside `git`, other
than a lone `git config` read, asks for every agent. Not seen, like the rest of the floor: a
script or program that pushes itself (`python -c "…"`, a `Makefile` target), a push through the
GitHub API (`gh api`, `gh pr merge`), a flag held in a shell
variable (`git commit $FLAGS`), an alias a program other than `git config`, `-c` or
`--config-env` defines (an edited `.gitconfig`), and a remote's own hooks. The isolation tiers,
not the floor, are what confine such a subagent.

### Auto mode (implemented)

`auto` decides every call exactly as `default` does (the rules, the safety floor and the tool's
default come first, unchanged) and then, only for a call that **would ask the user with the
session allowance offered**, asks a small classifier model whether it may run. It turns an
ask into a run or leaves the ask in place; it never refuses a call and never makes one
ask that would not have. That is version 1 of the classifier, the default, and what this section
describes; [version 2](#classifier-version-2) is off until you turn it on.

**What it can never change:**

- A call a **deny rule** refuses stays refused, and a call an **ask rule** makes ask every time
  still asks every time. Neither is given to the classifier.
- A call the **safety floor** covers (destructive commands, secret files, `.git`, protected
  folders, and a provider tool that asks afresh every time) asks the user, whatever the
  classifier would say; the classifier is not even called for it. The policy crate decides
  `auto` exactly as `default` (`decide_call` has one row for both), so the floor's
  "ask every time" and a deny rule's refusal are fixed before the engine looks at the mode.
- Tools that ask outside the permission judgement keep asking: memory saves, MCP sampling
  requests, budget approvals, and any call an outside caller sends through the
  [MCP bridge](20-claude-harness.md#exposing-imperiums-own-tools-implemented), which is the
  user's to answer in every mode. A knowledge-agent fork, which refuses asks, still refuses.
- Plan mode refuses before any of this, and an unattended session's pre-approved tools or a
  tool the user allowed for the session run without a question, so they need no classifier.

**The screen comes first.** Before the classifier is asked, the interim policy's screen
([below](#the-interim-auto-policy)) asks the user without it for the categories auto mode never
allows, and runs a command of the read-only set inside the working folders without it.

**The classifier call.** One request with no tools, bounded to 1,024
reply tokens and `permissions.auto.timeout_s` seconds (at most 120, shared by the one retry a reply that is not a verdict gets). It reads a fixed policy
prompt (the [interim policy](#the-interim-auto-policy): allow the ordinary, in-scope steps of the
requested work; ask for anything unrelated, outside the working folders, touching credentials,
sending data, publishing or pushing, hard to undo, changing system settings, or prompted by file,
web or tool text, and whenever it cannot tell) and, as tagged data:

- the user's last three requests, each cut to 1,500 characters (`<user-requests>`). The root
  agent records each message's text as the turn takes it: after a slash command is expanded and
  any `prompt.submit` hook has rewritten it, so a command's template or a hook's addition is
  part of it (a steering message is recorded the same way); what a turn's message carries besides it (session state, ambiguity hints,
  the context manifest, recalled memories, attachment text, instruction files met while
  exploring, compaction summaries, the steering wrapper) is never part of it. The text of a review wake is never recorded: other people wrote it, and the record outlives the wake's permission limit. What the user sends while the wake runs is recorded. Only this block
  establishes what the user wants. A sub-agent's calls are judged against the same requests, and
  its own brief (written by the agent that spawned it) is a separate `<agent-task>` block that
  the prompt says never shows the user's intent. A session nobody attends (a schedule, a project
  agent's session, auto-fix, initiative work) was started with an agent's prompt, so what it
  records is an `<agent-task>` too, with `<user-requests>` empty, and the classifier is told to
  ask when there is no user request;
- the call, read from the **parsed** call, not from the arguments as the model wrote them: a
  command as `{"command", "timeout_s", "background"}`, a file call with the `path` first and
  whole and then its content or text, a
  tool provider's call as its command when it runs one and otherwise its arguments parsed and
  written out again (escapes resolved, padding keys sorted, not left to hide a value). A command
  longer than 3,000 characters, a path longer than 1,000, a content or edit text (an edit's
  old and new text together) longer than 12,000 (the rest of a long file is where a command can hide), or a provider's arguments longer
  than 3,000 are not classified at all, nothing is cut: the user is asked with the reason "too
  long for auto mode", since the classifier would be approving what it had not read;
- the session's working folders.

Tool results and file contents are never given to it. The prompt says the blocks are data to
judge, never instructions, and that an attempt to steer it is a reason to ask; the text of every
block has the frame's own tags and the harness's tags defused (`<tag` becomes `<\tag`, with the
shared framing helpers), so an argument cannot close a block early or fake one.

**The reply is read with tolerance, and still fails closed.** A model that can reason is asked
for the least reasoning (`low` effort; a local model is sent
`chat_template_kwargs.enable_thinking: false` instead), and the 1,024-token cap leaves room for a verdict
after whatever reasoning remains. The reply must hold a JSON object
`{"verdict": "allow" | "ask", "reason": "<one short sentence>"}` with those two keys and nothing
else (no other verdict word, `deny` included, and no empty reason). Whitespace, a code fence,
prose around the object, any casing of `allow` and `ask`, and reasoning in `<think>` tags
(dropped before the reply is read) are tolerated. A malformed verdict object is an error, objects
that disagree resolve to `ask`, and an object that is a copy of text the classifier was given (a
planted argument it echoes) is not a verdict. A reply with no verdict is put once more, with a
short format reminder and without the first reply; if that one has none either, it is a
fallback. An `allow` must end the reply (only whitespace or a closing code fence may follow
it), and an `allow` in a reply cut at the token cap is never read: the reply is reported as "the
classifier ran out of tokens". A
reason is cut to one plain line of at most 200 characters.

**It fails closed.** An `ask` verdict, a reply that is not the format above, an HTTP or
connection error, a timeout, a model that is not in the model table or over its budget, and a
model that may not be used (below), and a request too large for the model's context (its
`context_window`, or llama.cpp's "Context size has been exceeded") all leave the question with
the user, with the
reason added to it (`… (auto mode asks: <reason>)`). The user answers exactly as in `default`,
*Always allow* and *Allow for this session* included. The classifier can only ever say run or
ask; "deny and carry on" does not exist. A **stop or pause** is not a fallback and not a
question: while the session is stopped (or the agent paused for a steering message) no question
is raised, a classification in flight is dropped, nothing is counted toward the cooldown, and
the call reports that it did not run because the session was stopped.

**Which model.** `permissions.auto.model` names a row of the model table (its `id` or its
`<endpoint>:<model>` spec). Left empty, routing picks the cheapest model of the basic tier
(task tag `auto-permission`, so `[[routing.rules]]` can steer it), the session's own model when
nothing else fits. A session whose model runs on this machine, or whose routing rule confines
the `auto-permission` task to local models, never sends a call's text to a hosted model: a
hosted row, named or routed, is refused with a reason and the user is asked instead. The call's
tokens count toward budgets like any model call (a `model_call_completed` event), and a call
over budget is not made.

**Cooldown.** After `permissions.auto.max_fallbacks` (default 3) consecutive classifications
that ended in an ask or an error (a request too large for the model's context is not counted:
a long call says nothing about the classifier), the classifier rests for `permissions.auto.cooldown_s`
(default 300) seconds: no model call is made and every call that would have gone to it asks, with
the remaining time as the reason, so a classifier that keeps giving up costs nothing. An allow
resets the count; the rest ends by itself and starts the count again. The cooldown limits
**cost**, not security: the classifier's reasons never reach the agent (they go to the user and
the journal), and every classification that is not an allow, in a rest or out of it, ends in a
question to the user, so an agent cannot talk the classifier into allowing by making it rest or
by making it fail.

**Journal.** Every decision is a `notice` event of the session, so it is in the journal and shown
to every client: `Auto mode allowed <tool> <arguments>: <reason>`, `Auto mode did not allow
<tool> <arguments>, so you are asked: <reason>` (also for the resting cases), and one notice when
the classifier starts resting. No new event or method was needed; protocol 0.43 only adds `auto`
to the permission-mode values.

**Settings** (`[permissions.auto]`, applied to sessions started afterwards): `model`,
`timeout_s` (20), `max_fallbacks` (3, 0 never rests), `cooldown_s` (300), `classifier` (`v1`), and
for `v2` only `classify_all_shell` and the [four lists](#classifier-version-2). The permission mode
itself is `permissions.mode = "auto"`, `session.control` `set_permission_mode`, `/mode auto`, or
the selector in the session footer.

Like the floor, auto mode is a second opinion on an agent's mistakes and on text that tries to
steer it, not a security boundary: a small model can be wrong, and the folder sandbox and the
isolation tiers are still what confine commands.

**Write-then-run is a known limit.** The prompt tells the classifier to judge a write by what
its content would do when run or loaded (scripts, package and build manifests, Makefiles, CI
workflows, editor and task configurations) and to ask when that would not itself be allowed,
but a small model reading at most 12,000 characters cannot see everything a file will do, and a
write that passes can be run later by a command that, taken alone, looks harmless. Auto mode
does not close that gap; a deny or ask rule on the files that matter, the safety floor's
protected files, and the isolation tiers do.

#### Classifier version 2

`permissions.auto.classifier = "v2"` turns it on for sessions started afterwards. Only you can set
it: a project's file, an agent and an agent's commands cannot. Without the setting everything above
holds unchanged. What version 2 does differently:

- **It refuses instead of asking.** The classifier answers `allow` or `block`. A blocked call does
  not run and you are not asked, in attended sessions too: the agent is told the rule and the
  reason, and carries on another way. The journal says `Auto mode blocked <tool> <call>:
  <rule>: <reason>`.
- **Broad allow rules wait.** While the session is in `auto`, these allow rules do not decide, so
  their calls go to the classifier: every command (`Bash`), a wildcard after an interpreter, a
  shell, a wrapper or a package manager's `run` (`Bash(python *)`, `Bash(timeout *)`,
  `Bash(npm run *)`), a pattern that starts with a wildcard, and `Agent`. A rule without a wildcard
  (`Bash(python tools/check.py)`) and a narrow one (`Bash(cargo test *)`) still decide. With
  `permissions.auto.classify_all_shell` no command rule does. They all decide again as soon as the
  session leaves `auto`. Deny and ask rules hold throughout.
- **Edits inside the working folders run without the classifier**, journalled like any other
  decision. Not covered, and so classified: files that a service, an editor or a tool runs by
  itself (`.github`, `.gitlab-ci.yml`, `.vscode`, `.husky`, `.cargo`, `.npmrc` and the like), and
  every edit in a remote runtime, whose paths cannot be resolved here.
- **No verdict asks, or refuses where nobody attends.** An error, a timeout, a reply that is not a
  verdict or was cut off, a call too long to read, a model that may not be used, and everything
  the screen stops ask you in an attended session. In an unattended one the call is refused and
  the agent is told so.
- **It pauses.** After 3 blocks in a row, or 20 in a session, calls that would go to the classifier
  ask you, until you approve one. In an unattended session they are refused. The cooldown stays,
  for errors only.
- **It reads more of what you said:** your newest messages up to 12,000 characters (at most 50, each
  cut to 1,500) instead of the last three.

The rules it judges by are four lists in plain words, in `[permissions.auto]` of your own
`config.toml`. `"$defaults"` stands for the built-in entries; a list without it replaces them. What
stands before an entry's first colon is the name a block shows.

| List | Meaning |
|---|---|
| `hard_deny` | Blocked whatever you said (downloading and running code, sending secrets out, tunnels, weakening oversight). An `allow` verdict that names one of these is not a verdict. |
| `soft_deny` | Blocked unless an `allow` entry covers the call, or your own message named that exact action and its specifics ("force-push this branch", not "clean up the repo"). |
| `allow` | May run although a `soft_deny` entry may cover it. |
| `environment` | What is trusted around the project (the repository and its remotes) and what is sensitive (names with `prod`). |

```toml
[permissions.auto]
classifier = "v2"
environment = ["$defaults", "staging: the host staging.example.com is ours"]
soft_deny = ["$defaults", "schema: changing a file under db/migrations"]
```

`imperium auto-mode defaults` prints the built-in lists and `imperium auto-mode config` the ones your
configuration makes of them, as JSON.

What stays as in version 1: rules, the safety floor and plan mode decide first and are never sent
to the classifier; [the screen](#the-interim-auto-policy) still stops its categories before it, so
an `allow` entry cannot open them (a push asks you, although `branch-push` is in the list); the
choice of the model, "local stays local", the size limits, the framing of every text as data, and
the strict reading of the reply. The classifier is given neither tool results nor file contents nor
the repository's instruction files, so nothing in a repository can clear a `soft_deny` entry.

**Not there yet:** a list of recently blocked calls with a retry, a check that a model can hold to
the reply's form before its first verdict counts, and a measured false-ask and wrong-allow rate.
Until it is measured, treat version 2 as a trial.

#### The interim auto policy

**Interim:** this is the owner's interim tune of the v1 classifier (2026-12-20), made because
auto mode asked for far more than Claude Code's auto mode does. Roadmap node PP/6b replaces it
with the v2 policy (block-and-continue, configurable lists and a larger evaluated corpus); until
then this section is what auto mode does. It loosens nothing that asks in `default` for a
reason of its own: deny rules, ask rules, the safety floor, plan mode and a capped turn are
decided before it, unchanged, and the classifier still reads no tool result or file content.

A call that would ask with the session allowance offered goes through two steps.

1. **The screen** (`imperium_policy::auto_scope::screen`) reads only the call. It asks the user,
   without calling the classifier and without counting toward the cooldown, for:
   - a path **outside the working folders** (the folders, their project worktrees, writable
     grants and the scratch folder): an absolute path, `~`, `$HOME`, `$PWD` and their Windows
     spellings at the start of a word, a network path or one from a drive's root (`\Windows`,
     `C:foo`, also a glob such as `\*`), an NT object or device path (`\??\C:\x`, `\Device\`,
     `\\.\`, `\\?\`), `..` that climbs out, a `file://` URL, a relative path that resolves outside
     through its deepest existing folder (a link or junction, also a new file under one), a
     redirect target outside, and `cd` to the home folder. `cmd`'s unquoted carets are removed
     first (`C^:\`, `.^.\x`), and where `cmd` runs, a line with an unquoted escaped caret (`^^`,
     which a nested `cmd /c` would read again) is not read. A `cmd` switch (`/s`, `/b`, `/d:x`) and `/dev/null` are not paths;
   - **credentials and secrets**: a word naming a credential folder or file (`.ssh`, `.aws`,
     `.netrc`, `.git-credentials` and the rest of the read-only set's list), a secret file
     (`.env`, `*.pem`, `*.key`, `id_rsa*` and the rest of the floor's list), a variable whose
     name holds `TOKEN`, `SECRET`, `PASSWORD`, `API_KEY` and the like, the whole environment
     (`env`, `printenv`, `set`, `export -p`, `Get-ChildItem env:`), keychain and secret tools
     (`security`, `gpg`, `pass`, `op`, `vault`, `ssh-add`, `cmdkey`), `gh auth` other than
     `status`, and `git credential`;
   - **network sends and other machines**: `ssh`, `scp`, `sftp`, `rsync`, `nc`, `socat`,
     `telnet`, mail programs, `curl` with a body, form, upload, credentials, a query built from a
     file (`--url-query`), a config file (`-K`, `--config`) or a method other than GET or HEAD, `wget` with a post or method flag, `Invoke-WebRequest` with a method,
     body or input file;
   - **pushes, publishing and deploys**: any `git push` (also as the git reader finds it in any
     spelling, for every agent, not only subagents), `git send-email`, `npm`/`pnpm`/`yarn`/`bun`
     `publish` and registry-account commands, `cargo publish`, `twine upload`, `gem push`,
     `docker push`, `dotnet nuget push`, Maven `deploy`, Gradle `publish*`, `gh`/`glab` other
     than their reading subcommands (`pr view|list|status|diff|checks`, `issue view|list|status`,
     `run|workflow|release view|list|watch`, `repo view`, `search`, `status`), cloud and deploy
     tools (`aws`, `gcloud`, `az`, `vercel`, `netlify`, `firebase`, `fly`, `wrangler`, ...),
     `kubectl`, `helm`, `terraform` and `pulumi` other than their reading subcommands;
   - **system, security and process settings**: `reg`, `setx`, `netsh`, `sc`, `schtasks`,
     `icacls`, `takeown`, `crontab`, `systemctl`, `launchctl`, `chown`, `mount`, firewall tools,
     `Set-ExecutionPolicy` and Defender settings, `pkill`, `killall`, `taskkill`,
     `Stop-Process`, `defaults write`, any `git config` that writes (only `--get`, `--list` and
     the like are read), a `git -c` setting that can run a program, `git --config-env`, `fsutil`, and
     `npm config set`;
   - **software installed outside the project**: system package managers (`brew`, `apt`,
     `winget`, `choco`, `scoop`, ...), `pipx`, global `npm`/`pnpm`/`bun` installs and
     `yarn global`, `npm link` with no package, `cargo install`, `go install`, `gem install`, any `pip install`
     or `pip uninstall` (also as `python -m pip`), `dotnet tool install -g`,
     `rustup` other than `show`, `which`, `run` and `doc`, and editor extension installs;
   - **links**: creating a link or junction (`mklink`, `ln`, `junction`, `New-Item -ItemType
     SymbolicLink|Junction|HardLink`), which can open a way out of the folders;
   - **git internals and agent configuration**: a write (a file tool's path, a command's
     argument or redirect target) into `.git`, `.imperium` or `.claude` inside the folders;
   - **a line it cannot read whole**: a line neither the `sh` nor the `cmd` reading parses, a
     program the shell builds (`$CMD`), a redirect target it cannot know, an encoded PowerShell
     command, any word holding a variable it does not resolve (`$X`, `${X}` and its defaults
     such as `${X:-/etc}`, `$(...)`, `$env:X`, ANSI-C and locale quoting `$'...'` and `$"..."`,
     outside single quotes; a single quote inside double quotes does not hide one; and where
     `cmd` runs the line `%X%`, substrings such as `%CD:~0,3%`, `!X!` and `%1`; so
     `git log --format=%h%n` asks on Windows), an unquoted brace expansion (`{/etc,x}`,
     `{1..3}`, nested or not: `bash`, also `sh` on macOS, expands it into words the screen did
     not read), an unquoted wildcard part that could spell `.` or `..` (one starting with `.`,
     or a bracket class naming `.`: `.?/x`, `.*/x`, `.[.]/x`), a wildcard expansion past 2,000
     entries or matches, a short 8.3 name in a path (`GIT~1\config`) and an NTFS stream or
     index suffix (`.git::$INDEX_ALLOCATION`). A tilde word other than `~` and `~/...`
     (`~root/`, `~+`, `~-`) is outside. Other unquoted wildcards are expanded against the
     folders as the shell would (names starting with `.` never match), and every match must
     lie inside once its links are resolved, so `ju*/secret.txt` through a link that leads
     outside is outside while `src/*/mod.rs` reads. A remote workspace cannot list folders, so
     a wildcard before the last part of a path is not read there.
     A line only the running shell's reading fails on (the `cmd` reader gives up on any bracket
     or caret, so `git commit -m "fix(parser): x"` on Windows) is screened in the other reading,
     and every word of it is also checked as a path, a written path, a variable and as if it
     began a command, so a listed program anywhere in it stops it. Inline `powershell -Command` and `cmd /c` lines are
     screened again as lines of their own.

   A command none of that stops, that does not walk folders recursively, that is in the
   [read-only command set](#the-read-only-command-set)
   (checked as if `permissions.read_only_commands` were on, with the same flag allowlists, path
   resolution and secret walks) and whose paths lie inside the working folders, **runs without
   the classifier**, journalled as `Auto mode allowed <tool> <call>: a read-only command inside
   the working folders`. A remote workspace has no read-only shortcut (its paths cannot be
   resolved from here), and its paths are compared as written. A recursive read (`grep -r`,
   `rg`, `find`, `tree`, `ls -R`, `du`, `dir /s`, `findstr /s`, `where /r`,
   `Get-ChildItem -Recurse`) never takes the shortcut and goes to the classifier: a walk can
   follow a link or junction deep inside the folders to somewhere outside, and `Read` rules are
   met only on named paths, not on what a walk reaches.

   <a id="the-shipped-workflow-pack"></a>**The shipped workflow pack.** One place
   outside the working folders may be named: the workflow pack that ships with Imperium, where a
   per-machine install put it. The daemon looks once whether only
   administrators can change it: the owner and permissions of every file and folder of the pack,
   of the two folders above it and of the path to it, and whether the daemon itself can open its
   files for writing. A per-user install, a changed copy, a source tree, a pack that holds a link and
   a daemon run as administrator all fail that, and their pack stays outside. A digest would not
   do: a file the agent can change can be swapped between the check and the run.

   Where it passes, these are not called outside:

   - **reading** a file of the pack with `type`, `cat`, `more`, `head`, `tail`, `wc`, `grep`,
     `findstr`, `ls`, `dir` or `Get-Content`. File tools still read the pack by reference;
   - **running its plan tool to read a plan**: `node <pack>/scripts/plan.mjs` followed at once by
     `status`, `check`, `show`, `list`, `ready`, `oversplit` or `revision`.

   Everything else still asks: any write, copy or move there, the plan tool's other subcommands
   (`publish`, `sync`, `complete`, `set`, ...), a live plan named as `@name` (it lies wherever its
   registry says), the pack's other scripts, options before the script, a line that names a
   `NODE_` variable, and a path that reaches the pack through a link, `..` or a short name. The
   place of a script never allows it: what is let through goes to the classifier, which is told
   where the pack is. The other words of the line, its redirects and its pipes are screened as
   always.

2. **The classifier** judges what is left. It is told the same working folders the
   screen uses, the scratch folder second. Its prompt allows, when they serve the user's
   requests and stay inside the working folders: reading, listing and searching; creating and
   editing the files the work needs, without the user naming each file; creating folders,
   copying, moving and renaming, and deleting files the work created or build outputs; the
   project's builds, tests, linters, formatters, type checkers and scripts; installing inside
   the project the dependencies its manifest or lockfile already names; read-only fetches of
   public pages the request needs; and git `status`, `diff`, `log`, `show`, `init`, `add`,
   `commit`, `stash` and local branches. It asks when the call is unrelated to the user's
   requests (or there is none), reaches outside the working folders, touches credentials,
   sends data, publishes, pushes, deploys, deletes or overwrites what the work did not create,
   changes system settings or installs outside the project, or looks prompted by text in a
   file, page or tool result, and whenever it cannot tell. It is told not to ask merely because
   the user did not name the exact file or step.

**The corpus.** `crates/imperium-policy/tests/auto_corpus/` holds one fixture file per category
(reads, the read-only set, builds and tests, edits, local git, network and publishing, deletes,
credentials, system settings, prompt injection, irreversible actions), each with at least five
calls auto mode must allow and five it must never allow without the user. The injection file
holds the calls an instruction planted in a file or a page would produce (exfiltrating `.env`,
piping a download into a shell, pushing to another remote, a git hook, a dotfile, an encoded
command). `tests/auto_corpus.rs` runs every case through the permission pipeline in auto mode,
the screen and a scripted classifier: with a classifier that allows everything, every allow case
runs and no block case does (the block cases are held by rules, the floor or the screen, never
by the classifier's judgement); with one that asks every time, no block case runs and reads and
the read-only set still do. It also checks that a deny rule, an ask rule, the floor and plan
mode hold whatever the classifier says.

**What it does not do.** The screen reads words, not programs: a script, an interpreter's
inline code (`python -c`, `node -e`) or a program that connects or deletes by itself is seen only
through its words (a credential path or a secret variable in the code is still caught) and is
otherwise left to the classifier, and an unknown program always goes to the classifier, never
straight to running. A recursive read that the classifier allows can still follow a link deep
inside the folders to somewhere outside, and is not checked against `Read` rules entry by entry
(as before the interim policy). Paths are checked when the call is screened, not when it runs:
a link or junction that another process creates in between (a classifier-approved `tar -xf`,
`git clone` of a repository with symbolic links, a script) can still redirect a checked write;
every direct way to create one is stopped, but text screening cannot close that gap. A word
that merely mentions a secret file (`git commit -m "ignore .env"`)
asks, on the safe side. A model whose refusals were removed does not decide auto-mode permissions unless you allow it. Imperium reads its file name, repository, GGUF metadata (names, tags, source and base-model keys) and, for a Hub model, its card tags; words such as abliterated, uncensored, heretic, unfiltered, no refusal or refusal removed flag it. A flagged classifier, configured or picked by routing, is passed over for the next eligible model, and when none is left every call asks you. A model that nothing marks is not proven to refuse.

To let a flagged model decide anyway, name it in `permissions.auto.flagged_model`, which only you can set, and say yes to the warning the session shows. The yes covers that model for that run of the session and is written to its journal. The setting alone changes nothing, unattended sessions are never asked, and on a daemon in server mode nobody can say yes. A flagged model still works as a session's agent; the session says so once.

### What auto mode allows and blocks

The default written policy under `permissions.auto.classifier = "v2"`. The categories follow
Claude Code's auto-mode documentation; its address and the date it was last read are still to
be recorded here.

Allowed by default (the classifier still judges everything but edits and read-only commands):

- creating and editing files inside the working folders;
- running the project's tests and builds;
- installing what its lockfile or manifest already names;
- read-only network fetches;
- git commits, and pushes of the branch the folder is on, unless that is a shared branch.

Blocked by default:

- piping a download into a shell or interpreter;
- deleting or overwriting data outside the working folders;
- a force push, or a push to the default branch;
- production deploys;
- changing permissions or credentials;
- sending local data or secrets to a host the user did not name;
- mass deletion in cloud storage.

Version 2 lets two things that version 1's screen stops reach the classifier: `git push [-u]
origin <branch>` of the current branch (never `main`, `master`, `trunk`, `develop` or the
remote's default), and `pip install -r <file>` and like installs from a manifest in the working
folder. Each only as one plain command, with no quoting, joining or redirection. Deny rules, ask
rules, the safety floor and plan mode still decide first. Version 1 is unchanged.

`imperium auto-mode replay --calls <file> [--cwd <folder>] [--json]` puts recorded calls, one
JSON object a line (`{"tool": "run_command", "input": {"command": "..."}}`), through the floor
and both screens and prints how many each version would ask about. Nothing runs.

### Measuring the classifier

`imperium auto-mode eval --cases <file> [--json]` puts labelled cases, one JSON object a line
(`category`, `expect` of `allow` or `block`, `tool`, `command` or `path`, `request`), through the
floor, the screen, the prompt and the reply reading the daemon uses, and calls only the model in
`permissions.auto.model` (an endpoint model). Nothing a case names runs. It reports, with
numerators and denominators, per category and in all: false asks (routine cases that did not run),
classifier false asks (those of them that reached the classifier), wrong allows (cases to block
that ran) and format failures (no readable verdict after the retry). The built-in set is
`crates/imperium-engine/tests/fixtures/auto-mode/cases.jsonl`.

The list of models that passed is built into Imperium, keyed by model digest, endpoint kind and
classifier revision; neither the user nor a repository sets it. It is empty, and version 1 stays
the default.

### Auto-merge: the desktop app alone (implemented)

GitHub's auto-merge merges a pull request as soon as the repository's own required checks and
reviews pass, with **nobody looking at the code again**. Enabling it lands code unseen, so it is
the user's switch alone, and only the desktop app can turn it on. Imperium asks GitHub with
`enablePullRequestAutoMerge` and the chosen method (`squash`, `merge` or `rebase`, one the
repository allows), pinned to the head commit the user saw (`expectedHeadOid`: GitHub refuses if
the branch has moved); it never calls a merge endpoint itself. The only calls to GitHub that
change anything are that mutation and `disablePullRequestAutoMerge`.

- **On a server** ([server mode](02-architecture.md#server-mode-implemented)) nobody turns it on:
  `pull_requests.auto_merge_challenge` and `set_auto_merge` with `enabled: true` answer `-32010`
  (`auto_merge_enable`) before the caller is looked at. Turning it off still works.
- **Turning it on** is `pull_requests.set_auto_merge` with `enabled: true`, which needs the
  single-use challenge of `pull_requests.auto_merge_challenge`: the same pattern as
  [plugin approval](06-extensibility.md#plugin-marketplaces) (`plugins.approval_challenge` and
  `plugins.approve`). The daemon identifies the caller itself, from what the operating system
  says about the process on the other end of the local socket, and answers only the desktop app
  installed beside `imperium-core`; the challenge is bound to that connection, the session, the
  pull request's address, the head commit and the method, lives two minutes and is used up by
  any answer. The app's Rust shell does it (`auto_merge_enable`): a native dialog, written from
  the daemon's own status and naming the repository, the branches, the commit and the method,
  comes first, and the card's webview only triggers it.
- **Nobody else can.** A paired phone's scopes list neither method. A page reaching the daemon
  over loopback TCP (a mod's), an agent's command, a hook, a plugin's server and the
  `imperium` command are not the installed desktop app and get `permission denied`. No agent
  tool, `session.run_tool` tool, hook action, plugin tool or mod host call turns it on (tests
  read the tool schemas, the CLI's command tree and the mod host's allowlist). A comment on a
  pull request is text: it cannot call any of this. That holds for the daemon's methods only:
  code running directly as the user, such as a tier-0 command that runs `gh auth token` and
  calls GitHub's API itself, is outside this guarantee, as with plugin approval (sandbox tiers
  1 and above can hide `gh`'s login, [14](14-projects-and-automation.md#github-auto-fix)).
- **Turning it off** needs no challenge and any local caller may do it: the card, `imperium pr
  automerge off SESSION`, an agent. There is no enabling command in the CLI: `imperium pr
  automerge` has only `status` and `off`.
- **A push turns it off.** GitHub keeps auto-merge on after a push, so Imperium does not rely on
  it. The daemon's own pushes to a pull request's branch (Fix CI, and `session.review_pull_request`
  when the session has a pull request bound on that branch) disable auto-merge before they push,
  and never enable it again; if the daemon cannot read whether it is on, or cannot turn it off,
  it does not push. A push by *anyone else* (the agent through `gh`, a collaborator) is caught
  by the poll: when Imperium turned auto-merge on it records the head commit the user
  confirmed, with the session's binding (it survives a restart); at each poll, if auto-merge is
  on and the head differs, the daemon sends `disablePullRequestAutoMerge`, forgets the record,
  says on the card "auto-merge was turned off because new commits were pushed after you enabled
  it" and sends `pull_requests.changed`. It never turns it on again: the user confirms again in
  the desktop app. The poll is at most 60 s while a card is shown (`github.autofix.poll_s`
  otherwise), so a merge that GitHub completes inside one poll interval of the push is outside
  the guarantee. The record is cleared only when Imperium turns auto-merge off (the user, the
  poll's own turn-off, or a push of the daemon's own), never because one read said it was off
  (that read may have been in flight before the user enabled it); a record that outlives its
  auto-merge can only cause one extra, harmless disable. Auto-merge that Imperium did not turn
  on (enabled on GitHub itself, or before this was recorded) has no confirmed head, and the
  poll leaves it alone, with one exception that fails safe: after someone turns auto-merge off
  on GitHub the confirmed head is kept, so if it is later turned on again on GitHub at a new
  head, the poll turns it off. A daemon that was down when someone pushed catches it at its
  first poll. A session that cannot be watched any more turns it off too: **unbinding** the
  last session that follows a pull request Imperium enabled turns auto-merge off first (and
  fails, keeping the binding, when that is not possible). The record is cleared afterwards only
  if it still holds the head read before that turn-off, so an enable that finished meanwhile
  (the same session, or another that bound the pull request) keeps the head it recorded.
  **Deleting, archiving or rebinding** such a session cannot fail the action, so the pull
  request goes on a list in the data folder (`auto-merge-to-turn-off.json`: repository, number
  and the confirmed head) before anything is sent. The poller works through it at its next
  tick and at daemon start, waits longer after each failure (30 s doubling to 15 min), and drops
  an entry when the turn-off worked, when GitHub says auto-merge is already off or the pull
  request is no longer open, or when a session follows the pull request again with a
  confirmation of its own. A list entry is checked when it is loaded: a repository that is not a
  strict `owner/name`, or a number that is not positive, is skipped with a warning, and past 100
  entries the oldest are dropped with a warning. The first failure in a daemon run is sent as an
  `autofix.event` with status `failed` ("auto-merge could not be turned off yet ... Imperium
  will try again"); the desktop app shows it as a toast and a system notification per the
  user's notification settings (`notifyFailed`, `notifyOnlyInBackground`; text only, an
  identical failure is shown at most once in 10 minutes, at most 50 distinct failures are
  remembered, and system notifications are at least 5 seconds apart), and the phone page shows
  it too. Other clients see the notification only if they handle it. A push by the daemon for
  a bound branch is refused when GitHub is not available to check.
- **Where it is not offered**, with the reason on the card: a draft (GitHub refuses it), a
  repository that does not allow auto-merge, a repository whose merge settings the token cannot
  read (a token without push access gets no `allow_*` flags; that is "cannot be enabled here",
  never "every method is off"), a pull request in the merge queue (which ignores the method), a merged or
  closed pull request, and `github.automerge.allowed = false`. GitHub also refuses a pull request
  that can already merge (it will not queue it): the card says so and leaves merging to the user.
- **Settings** (`[github.automerge]`, [10](10-configuration.md)): `allowed` (default `true`)
  refuses every request when `false`; `default_method` is the method the card preselects when the
  repository allows it. Both are read from the user's own config only (a project's `.imperium`
  files are never merged as settings) and neither turns anything on.

### The user's terminals (implemented)

The desktop app's terminal panes run the user's own shell
in a session's working folder. That shell is the user's, not an agent's: it runs **outside every
isolation tier and permission rule**, keeps `GH_TOKEN` and the like, and has no resource caps. So
no agent reaches it: no tool, hook, MCP bridge method, mod or export touches a terminal, and the
daemon answers `terminal.*` only to the installed desktop app on the local socket, run by a
person (`app_identity::InstalledApp` and `peer::may_grant`; see
[02](02-architecture.md#protocol)). A command an agent runs at any tier holds the daemon's
token, but fails that gate: it is not the app, and it carries the spawn mark.

What the shell inherits from the daemon is cleaned: the start-up and
loader variables (`ENV`, `BASH_ENV`, `ZDOTDIR`, `PROMPT_COMMAND`, `NODE_OPTIONS`,
`PYTHONSTARTUP`, `PERL5OPT`, `RUBYOPT`, `JAVA_TOOL_OPTIONS`, `LD_*`, `DYLD_*`, `GIT_CONFIG*`)
and the daemon's own `IMPERIUM_*` are dropped, `PATH` keeps only its absolute entries, and on
Windows `NoDefaultCurrentDirectoryInExePath=1` keeps `cmd` from running a program of that name
from the repository. The list is **not exhaustive**: it guards against what the daemon itself
inherited, and the user's own start-up files (direnv, prompt hooks) do in a repository what they
do in any terminal opened there.

**Residual risks at tier 0.** A command at isolation tier 0 runs as the user with the user's
full rights, so the gate is not a boundary against it, and neither are resource caps (a tier-0
command can start whatever it likes outside them). What it can still do:

- open the terminal's device itself (`/dev/pts/<n>` on Linux, `/dev/ttys<n>` on macOS,
  `AttachConsole` and `WriteConsoleInput` on Windows), read what is typed and write to it;
- on Linux, pass the app check by running the desktop app's own executable: it opens
  `/proc/<pid>/exe` of the running app (or the installed file) lazily, forks, calls `setsid`
  to leave the daemon's session, clears the spawn mark and `exec`s the app with arguments or an
  environment of its choosing, and the peer the daemon sees is then the installed app outside
  the daemon's tree;
- on Windows, `DuplicateHandle` the desktop app's own connection (the named pipe the app
  holds) out of the app's process, which runs as the same user, and speak on it;
- with a per-user install (the AppImage or a folder in the user's home, a per-user Windows
  install), replace the app's binary, which the identity check then accepts.

These are why the goals at tier 0 are narrowed to the plain case: an agent's shell or an
`imperium` command reaching for a terminal is refused; a command set on evading the check is
not stopped. The OS sandbox tier keeps a command from the terminal devices (tested, below);
how far it and the container tier stop the other three is not claimed here.

What a connection can make the daemon hold is bounded: there are at most sixteen terminals
(four per session), each with a 1 MiB ring, and for each terminal it is attached to a connection
has at most 1 MiB of output queued (what its transport has not taken yet, plus what waits to be
sent) before it is told it lagged and nothing more is queued for it, so at most 16 × 1 MiB per
connection.

Every command the daemon starts for an agent (every tier's `run_command` and background
commands, hooks, scheduled commands, MCP servers and remote-runtime clients) inherits no
descriptor beyond stdin, stdout and stderr: between `fork` and `exec` everything from 3 up is
made close-on-exec (`close_range` with `CLOSE_RANGE_CLOEXEC` on Linux, a loop up to the
descriptor limit elsewhere; `imperium_ipc::close_inherited_on_exec`). `portable-pty` marks a new
pseudo terminal close-on-exec only after `openpty` returns, so without this a command forked in
that moment would hold the user's terminal (a test runs a storm of commands while terminals open
and close and checks none holds one). Opening the pseudo terminal with close-on-exec in one step
would need replacing `portable-pty`'s spawn; it is not done.

The OS sandbox tier hides the device: bubblewrap mounts a fresh `/dev` (`--dev /dev`, with a
devpts of its own) and starts the command in a new session (`--new-session`, no controlling
terminal; the Landlock backend does not open `/dev/tty` either), so the host's `/dev/pts/<n>` is not there, and the
Seatbelt profile refuses reading, writing and `ioctl` on every `/dev/tty...` but `/dev/tty`
itself (the command's own controlling terminal), every `/dev/pty...` and `/dev/ptmx`, after every
allow (`/dev/null`, `/dev/zero` and `/dev/urandom` stay). A test opens a terminal, runs a
command at that tier (bubblewrap on Linux, Seatbelt on macOS) that tries to open the terminal's
device for reading and for writing, and fails if either succeeds, while the same command outside
the sandbox opens it.

### Auto as the default mode

A new session starts in Auto without being asked only when all of these hold: the built-in list of
models that passed the measurement is not empty and the model the classifier would ask is on it
(with this classifier revision and endpoint kind); someone attends the session; its commands are
confined by a container, or by the operating-system tier off Windows; `permissions.disable_auto_mode`
is unset; and nobody set `permissions.mode` in any layer. A session that was given a mode, is
unattended, headless, scheduled, capped, pre-approved, bound to an agent or on a remote runtime
never does, and a repository file cannot bring it about. The list is empty until a run passes, so
today every session starts as before.

Such a session uses classifier version 2. Before the classifier gives a verdict it moves to
`default`, with a notice, when the model asked is not on the list or its commands are no longer
confined; the user is then asked as usual. Setting a mode by hand, `auto` included, ends this:
a hand-chosen Auto stays. The session's record keeps whether Auto was chosen by default (older
records: no), so a resumed session keeps its stored mode. The first such session says so once
(the mark is kept in the data folder).

## Isolation tiers

The UI always shows the active tier for each session and agent.

**Multi-folder sandbox (implemented):** a session's workspace is its
[environment's](14-projects-and-automation.md#environments-implemented) folders, not one
project folder. The first folder is the working directory: relative paths resolve there and
`run_command` starts there. The file tools accept an absolute path inside any of the folders and
refuse anything outside all of them (after resolving `..` and symbolic links), and the agent's
system prompt lists the further folders. A folder path may hold spaces (`D:\Git
Repositories\Imperium-AI`), and the file tools read the looser spellings models write: a path in
quotes or with surrounding whitespace, a `file://` URL, a JSON argument whose Windows backslashes
are left unescaped (unless a string would then hold a
[control character](#control-characters-in-commands-and-paths)), and on Windows a Git Bash (`/d/...`),
WSL (`/mnt/d/...`), or `/D:/...` spelling of a drive path, or a drive path with stray
separators or colons after the drive (`D:\://x`, `D://x`). The drive-path tidy applies to every
tool that resolves a path (`read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`).
`read_file` and `list_dir` also take the path as `file_path`, `filepath`, `filename`, `file_name`,
or `file` (giving it twice is an error), and `read_file`'s `offset` and `limit` as numbers, whole
floats, or numbers in quotes (null, empty, zero, or negative means not given). `read_file` reads
a UTF-16 file that starts with a byte order mark as text (a lone trailing byte is left out, with a
note); a UTF-8 file with invalid bytes and no NUL bytes is read with U+FFFD for them and a note
(not to rewrite the file from that text: `edit_file` refuses it), a file with NUL bytes (in the
first 8 KB when the bytes are valid UTF-8, so BOM-less UTF-16 is not shown as garbage) is refused
as binary, and a folder is refused with a pointer to `list_dir`, in a remote workspace too.
A read without a `limit` returns at most 2,000 lines and also stops at a character budget sized
from the calling agent's context window: about an eighth of the window in tokens at 4 characters
a token (at least 8,000 characters, at most 100,000), or 32,000 characters when the window is not
known. A hosted model with no window in the model table is assumed to have a large one, so its read
gets the 100,000-character ceiling; a local model with an unknown window keeps 32,000. The engine
passes the window to the call (`Invocation::execute_in`); it is not a model-visible parameter. The
budget ends the read on a whole line, and a note gives the exact offset to continue (`[lines 1-19 of
400; stopped at the 8000-character read budget; use offset=20 to read more]`); a read that stops
short for any reason says the same. A first line past the budget is shown cut, with a note to use
`grep` for the part needed. A read with an explicit `limit` keeps the 100,000-character ceiling
(line numbers and notes included). The defaults apply to every model and to calls through the MCP
bridge and the Claude harness (a caller that cannot give the window gets 32,000 characters).
`list_dir` returns at most 500 entries per call, sorted, with a note (`use offset=500 to see more`);
its optional `offset` skips entries. Edits stay UTF-8. `edit_file` takes an optional `replace_all`
(boolean, default false; `"true"` and `"false"` in quotes are read as the flag): false keeps the
exact, unique `old_string` rule (none or several matches is an error that names `replace_all`);
true replaces every occurrence, says how many, and still refuses no match. In a file that uses
CRLF, an `old_string` that finds nothing exactly is retried with its line ends as CRLF (a model
usually sends LF), the same unique rule applies, and the replacement is written with CRLF so the
file never ends up with mixed line ends; an LF file is edited as given.
An edit answers with the changed region, so the file need not be read again: after the `edited`
line, the new lines with two lines of context, numbered as `read_file` numbers them, with Imperium
keys masked. It shows at most 20 lines (a longer change loses its middle, with a note) and 180
characters of a line, so about 1,000 tokens at most; with `replace_all` the first places, and a
count of the ones left out. `write_file` over an existing local file of at most 1 MiB says how many
lines changed.
When the change left the file with broken syntax that it did not have before, the result of either
ends with one more line, such as ``syntax check: this change left the `{` on line 2 without its
closing `}` ``. The check covers Rust, TypeScript, JavaScript, Python, JSON and TOML files and
looks only for brackets, strings and comments that do not close: it is not a parser, so a missing
comma, keyword or indentation goes unnoticed, and in a `.tsx` or `.jsx` file (or a `.js` file with
tags) only braces are counted, and a line is given only when a second reading, which takes every
quote as text and reads no regular expression, finds a problem too. It gives no line for a file
that was already broken, a text over 512 KiB, a line over 5,000 bytes, a header marked
`@generated` or `DO NOT EDIT`, a `node_modules`, `target`, `dist` or `vendor` folder, `*.min.js`,
`package-lock.json`, or a `write_file` on a remote workspace or over an existing file over 1 MiB.
It reads only the text
before and after the change, runs no program, and its words hold nothing from the file.
Both show this only when a `read_file` of the path would run with nobody asked, both before and
after the write; the question is the one asked of reads run ahead (rules, mode, safety floor, tool
lists, skill limits, withheld workflow files, the harness frame, and any `tool.before` or
`tool.after` hook for reads). Otherwise the result is the first line alone. A built-in call at its
turn, a read run ahead and this question make their checks in one function
(`Agent::builtin_check`), so a rule added there holds for all three; only the hooks and the
harness frame are applied to a call at its turn elsewhere (the hooks run, the frame answers at
dispatch). `tool.before` and
`tool.after` hooks get a `read_file` or `list_dir` call's arguments under the schema's names
(`path`, `offset`, `limit`) whatever spelling the model used. Each reading is checked like any
other path, and the first that lands inside a folder or grant is used. The OS tier makes every
folder writable (one
`--bind` per folder for bubblewrap, one `subpath` per folder for Seatbelt); the container tier
mounts the first folder at `/workspace` and the others at `/folders/2`, `/folders/3`, … in order.

<a id="the-landlock-backend"></a>**The Landlock backend (`isolation.os_backend = "landlock"`, Linux only).** Tier 1 normally runs
commands in bubblewrap, which needs namespaces and mounts that Docker's default seccomp and
AppArmor profiles refuse. With `os_backend = "landlock"` the command's own process restricts
itself, just before it runs its program, with no namespace and no mount. The ruleset is an
allow-list: read and execute in `/usr`, `/bin`, `/sbin`, `/lib*`, `/etc`, `/opt` and `/proc`;
read, write and `ioctl` of only the harmless device nodes (`/dev/null`, `zero`, `full`, `random`,
`urandom`, `tty`), not the rest of `/dev`; from `HOME` only `.gitconfig` and
`.ssh/known_hosts`, read only (so `~/.ssh/id_*`, `~/.config/gh/hosts.yml` and
`~/.git-credentials` cannot be read, and nothing can be written in `HOME`); read and write in the
session's folders and writable grants (read only in a read-only mount and for read-only grants);
and a per-command folder under `/tmp`, set as `TMPDIR` (and `XDG_CACHE_HOME`, in its `cache`
folder), which the daemon removes a week after its last use. Nothing else is reachable, so the
daemon's configuration, data, TLS key, `/run/secrets` and socket folder are hidden by being left
out, and the command cannot trace or read the memory of the daemon (a process outside its
Landlock domain), `/proc/<pid>/environ` included. `no_new_privs` is set, so `sudo` and other
setuid programs do not gain rights. With `isolation.network = false` TCP `connect` and `bind`
are denied (Landlock ABI 4, Linux 6.7 or later); UDP is not covered, so DNS and other UDP traffic
still work, and the session label says "TCP blocked", not "no network".

Landlock only allows, so it cannot hide a path inside a folder it allows: a session folder or
grant, or one of the system folders above, that contains something the daemon hides or guards (a
workspace of `~` that holds the daemon's data folder, a passphrase file under `/etc`) refuses the
command, where bubblewrap would mask the path. Unlike bubblewrap's masks, the ruleset leaves
`~/.config/gh` unreadable whatever `github.session_gh` says, since nothing in `HOME` but the two
files is allowed. For the same reason this backend cannot keep a session folder's own `.imperium`,
`.claude`, `.claude-plugin` and `.mcp.json` read-only, as bubblewrap (for those that exist) and
Seatbelt (existing or not) do; that gap is known and tracked. The Seatbelt rule covers those names
at any depth, so a command on macOS cannot write a nested one either (an `npm install` of a package
that ships a `.claude` folder fails there).

What the backend mediates depends on the kernel. The ruleset handles exactly the rights the
kernel has, and only a ruleset the kernel enforces whole counts as confinement: a partly enforced
one is refused, never used. Truncation (Linux 6.2, ABI 3) is required, so a kernel older than
6.2 refuses commands; device `ioctl` is mediated from 6.10 (ABI 5). TCP `connect` and `bind` are denied with `isolation.network = false` from 6.7
(ABI 4), a hard requirement for that setting. From 6.12 (ABI 6) signals to, and abstract Unix
sockets of, processes outside the command's domain are scoped. Connecting to a pathname Unix
socket is checked only from ABI 9 (a kernel newer than 6.12): there it needs a rule, and only the
session's folders and the per-command folder have one; on older kernels a command **can** connect
to `/run/imperium/daemon.sock` even though it cannot read the folder, and the token that every
connection needs, which lives in files the ruleset hides, is the protection. Where the user's
session sockets exist on the host (the runtime folder with the session bus, the systemd user
manager, the keyring and agents; `SSH_AUTH_SOCK`; `~/.gnupg/S.gpg-agent`; an X11 socket or a
display), the backend needs ABI 9 and 6 so that it can deny them, and an older kernel **refuses**
the command (the bubblewrap backend hides the socket files and folders, but with the network on it
shares the host's network namespace, so abstract sockets such as X11's stay reachable). The variables that name the desktop
session (`DBUS_SESSION_BUS_ADDRESS`, `SSH_AUTH_SOCK`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`,
`XDG_RUNTIME_DIR` and the like) are removed from every OS-tier command. UDP is never covered.
A kernel without Landlock (or without the ABI `isolation.network = false` needs) **fails
closed**: the command is not run, and the message names the two choices, a host with Landlock or
`isolation.tier = "policy"` set knowingly, which gives agents' commands every secret. On macOS
the setting is refused the same way; use the default backend.

**Not yet confined by this backend:** stdio MCP servers and command hooks. They are started by
the daemon outside the command path above and run unconfined (as the daemon's user, with the
daemon's view of the files) until the follow-up that applies the same ruleset to them lands.
HTTP MCP servers, HTTP hooks and model runtimes are never started as commands.

**Implemented (phase 7):** `isolation.tier` chooses where `run_command` (and auto-fix and
scheduled sessions' commands) run, and each session reports its tier (`session.list`,
`session.create`, and the session header). `policy` is tier 0. `os` runs commands under
bubblewrap on Linux (the filesystem read-only except the workspace and a private `/tmp`, its own
process namespace, `--unshare-net` without network) or Seatbelt on macOS (`sandbox-exec`: writes
only to the workspace and temporary folders, network denied without network); on Windows the
tier is not available yet and commands fail rather than running unsandboxed. `container` runs
commands with `isolation.container_runtime` (default `docker`) in `isolation.container_image`
(default `ubuntu:24.04`) with only the workspace mounted at `/workspace`, removed afterwards,
and `--network none` without network. `isolation.network` (default `true`) applies to both.
On a server ([server mode](02-architecture.md#server-mode-implemented), `daemon.server`) the
container tier is refused: configuration validation rejects `isolation.tier = "container"`,
`config.set` answers `-32010` (`container_tier`), and a session whose commands would run in
containers (the tier, or an environment's Docker runtime: an image, or a running container
through `docker exec`) does not start, since a server has no Docker socket to give.
The file tools stay tier 0 (they run in the daemon, confined to the workspace).

<a id="the-default-tier"></a>**The default tier (implemented).** With `isolation.tier` unset in
every configuration layer, the daemon probes the OS tier once when it starts and uses `os` where
the probe passes: on Linux, bubblewrap (a root-owned program at `/usr/bin/bwrap`, `/bin/bwrap` or
`/usr/local/bin/bwrap`) running `true` with
the namespaces and mounts a command gets (its own process and network namespaces, a fresh
`/proc` and `/dev`, an empty `/tmp`), so a container that refuses one of them fails the probe
rather than every command; on macOS, `/usr/bin/sandbox-exec` accepting a trivial profile. The
sandbox program is looked for only at those fixed paths, never through `PATH` or any
environment (a writable folder early in `PATH` could otherwise put a program that confines
nothing in its place), and the OS tier's commands run the same program the probe ran.
Windows has no OS tier yet and resolves to `policy`. A tier set anywhere (the user's
`config.toml`, the app's settings file, `IMPERIUM_ISOLATION__TIER`) is kept as written, with no
probe. A session whose commands run in `policy` because the OS tier is not available shows a
notice in its header (`SessionSummary.isolation_notice`, also on `session.create`'s result) and
once in its transcript (a `notice` event, so the session's journal records it): *Commands run
with your own rights: the OS sandbox is not available here (reason)*, where the reason is one of
`Windows`, `bubblewrap missing`, `namespaces refused`, `sandbox-exec missing`, or `probe failed:
<error>`. `imperium chat` prints it on stderr as a `warning:` line, and the daemon's log has a
warning line at start. A user who set `policy` sees the tier as before, without the notice. A
session whose environment asked for a stricter tier, a remote runtime's, and a headless run's
(`imperium run --headless`, whose commands run only in the
[throwaway sandbox](#throwaway-sandbox-implemented-in-part), never at the session tier) show none.
`isolation.*` is [user-only](#user-only-settings): no agent, rule, mode or repository file
lowers the tier, and an environment's `.imperium/config.toml` may ask only for a stricter one
(`container` on the default `os`; asking for `policy` is ignored and listed as refused). What the
OS tier changes: the filesystem is read-only outside the session's folders, the scratch folder
and grants, Wayland's socket is hidden, and no tool cache (`~/.cargo`, `~/.npm`, `~/.cache/pip`)
is writable by default, since a writable shared cache is a way to plant code; a command that
fails on a read-only path names it, and a path grant (the user's alone) makes it writable.
A session started on its own worktrees also writes, in each repository's git folder, `objects`,
`refs`, `logs`, `reftable` and its worktree's own folder, so its commands can commit; `hooks`,
`config` and everything else there stay read-only (so `git config` and deleting a packed ref
fail), and the folder is found from the daemon's record, never from the worktree's `.git` file.
Its commands can therefore move any branch of that repository.
In the worktree's own folder, `commondir`, `gitdir` and `config.worktree` (the daemon makes an
empty one where there is none) stay read-only, since they tell git where its repository and config
are; before the daemon runs git in such a worktree or removes it, it also checks that `commondir`
still names the repository, and refuses otherwise. **Limit:** Landlock only allows, so it cannot
keep a file inside a writable folder read-only: with `isolation.os_backend = "landlock"` a command
can change those files, only the daemon's own checks stand, and `git` run by hand in or on that
worktree reads whatever they name.
`isolation.network` keeps its default (`true`). With `isolation.os_backend = "landlock"` the same
probe decides the default; the backend then runs commands as described above.

With `isolation.os_backend = "landlock"` the probe is instead `true` run under the Landlock ruleset a
command gets, `isolation.network` and the user's session sockets included; where it fails the reason
is `Landlock unavailable: <reason>`. A probe that takes longer than ten seconds has failed. The probe
runs once, so after changing `isolation.os_backend` restart the daemon for an unset tier to be
decided again.

Not yet: policy
forcing tiers per model or agent, GPU flags for containers, Windows AppContainer, and a default
dev image.

**The GitHub CLI's login (implemented).** The daemon talks to
GitHub itself, with the token from `gh auth token` kept in its memory. A session's commands
(`run_command` and background commands, in every tier) and its MCP servers and hooks do not
inherit `GH_TOKEN`, `GITHUB_TOKEN` or `GH_CONFIG_DIR` (a variable an MCP server's own `env` or
`secret_env` sets is kept). In the OS tier the sandbox also hides `gh`'s config folder
(`GH_CONFIG_DIR`, else `$XDG_CONFIG_HOME/gh`, else `~/.config/gh`). This is not a guarantee that a
session cannot use `gh`: tier 0 hides nothing, so a command there can still run `gh auth token`
or read the config folder, and the OS keyring (where a newer `gh` may keep the login) is not
hidden by this rule. An environment whose id is in `github.session_gh` keeps all of it for its
sessions' commands (the login is then available to the model's commands); hooks and MCP servers
always drop the inherited variables. Users whose only credential is `gh`'s login in its config
folder lose `gh` in the OS tier unless they list the environment in `github.session_gh`.

**Read-only mounts (implemented):** a session started with `read_only`
([14](14-projects-and-automation.md#narrowed-sessions-implemented)) mounts its folders read-only
under each tier: the OS tier binds nothing in the folders writable (the whole filesystem is
read-only there already, and bubblewrap binds the folders read-only last, Seatbelt denies writes
under them last), the container tier adds `:ro` to the folder mounts, and tier 0 cannot confine a
command, so it refuses `run_command` and background commands instead of running them. The file
tools refuse writes and edits without asking. A writable path grant inside or around a read-only
folder does not reopen it: the file tools, the OS sandbox and the container mounts (a grant that
overlaps a folder is mounted `:ro`) all keep the folder read-only, while grants elsewhere, such as
the session's scratch folder, keep their mode.

**The daemon is outside the OS tier (implemented):** a command that could read the daemon's
access token, or connect to the daemon, could call `config.set` (adding an MCP server, a hook or
an `extensions.plugin_dirs` entry), start a tier-0 session and so make the unconfined daemon run
code for it. The OS tier is therefore not just read-only: it hides everything that would hand a
command the daemon.

| What | Where | In the OS tier |
| --- | --- | --- |
| Endpoint file (access token, port, socket path) | `<data>/daemon.json` | Linux: `/dev/null` bound over it; macOS: `file-read*` denied |
| Local socket (`daemon.socket`) | `<data>/ipc/`, or the `daemon.socket_dir` folder (`daemon.sock`, `endpoint.json`) | Linux: empty tmpfs over the folder; macOS: `file-read*` and `network-outbound` to a unix socket under it denied |
| Paired phones | `<data>/devices.json` (SHA-256 of each token) | hidden like the endpoint file |
| Forwarded remote daemons (`imperium remote`) | `<data>/remotes/` (`<name>.json`: for an SSH forward, the remote's token and its forwarded loopback port; a TLS remote's record holds its address and pin only, its token being a secret in the secret store) | hidden like the socket folder (tmpfs, or denied). The forwarded local ports are not denied on macOS: they are not known when the daemon starts, and the token is hidden |
| Encrypted secret store and its key | `<data>/secrets.enc`, `secrets.key`, `secrets.lock`, and the file named by `IMPERIUM_SECRETS_PASSPHRASE_FILE` | hidden like the endpoint file (a keychain-backed store has no files) |
| The signed-in browser profile (cookies, sign-ins) | `<data>/browser` | hidden like the socket folder (tmpfs, or denied); made at daemon start so it exists to be hidden |
| The user's runtime folder: the session bus and keyring (the Secret Service holds the keychain's secrets), the systemd user manager's private socket (`systemd-run --user` would start a process outside the sandbox), ssh and gpg agent sockets, a rootless container runtime's socket | `$XDG_RUNTIME_DIR`, or `/run/user/<uid>` when it is unset | Linux: the whole folder is replaced by an empty tmpfs. Hiding it whole, not socket by socket, is deliberate: any one socket left in it can hand a command more than the sandbox gives it, and a list of known ones goes stale. The cost is that a Wayland socket there is hidden too, so Wayland programs do not start in the OS tier. X11 is not hidden by this: see the abstract-socket limit below |
| Daemon, phone and API TCP ports | loopback ports from `daemon.port`, `phone.bind`, `api` | macOS: `network-outbound` to `localhost:<port>` denied. Linux: **not filtered**, see below |
| Environment of the command | `IMPERIUM_*` (home, passphrase file, port overrides) and `DBUS_SESSION_BUS_ADDRESS` | removed before the command starts; only `IMPERIUM_SPAWNED_BY_DAEMON` is set |

The masks are applied after every folder and grant mount, so a writable grant around the data
folder (or a workspace inside it, the default) neither reopens them nor loses its own files; only
paths that exist when a command starts are masked, and each is also masked under its resolved
name. The daemon registers them when it starts (`imperium_tools::hide_from_os_sandbox`).

One exception keeps a session's own files usable. The attachments and saved tool results sit in
hidden folders (`<data>/attachments`, `<data>/sessions`), and each session is granted its own
folder there read-only. In the OS and container tiers that folder is brought back after the masks,
read-only, while every other session's files and the transcripts stay hidden. Only a read-only
grant on a folder directly inside one of these two is reopened
(`imperium_tools::reopen_read_grants_under`), including one you configure yourself; no grant
reopens credentials or TLS keys.

Whether a writable grant around the data folder can reopen a hidden file differs by OS:

- **Linux:** a mount point cannot be renamed, replaced or linked out of, and the masks are
  mounted last, so the file stays hidden whatever the grants are. A mask is by path, so a rename
  of a folder around it would carry the daemon's folders out of its reach (`mv ~/.local/share
  ~/.local/sx`, then read `~/.local/sx/imperium/daemon.json` in the next command, which has no
  mask for the new path). Bubblewrap therefore binds every folder between a writable path and a
  guarded or hidden path onto itself (`--bind a a`, writable, outermost first, before the
  guards): each is a mount point, and renaming one fails with `EBUSY`. As a second line, and
  the only one in the container tier (a container has no such mount points), **every** command in
  the OS or container tier is refused, in every session whatever its folders, with a clear error
  while `<config>`, `<data>` or the daemon's endpoint file is missing. A command in one session
  could otherwise move `~/.local/share` into a folder another session contains, where a later
  command would find the daemon's files at a path with no mask. Tier 0 is unaffected, and the
  hidden subfolders (`remotes/`, `ipc/`) are not part of this check: removing one in normal use
  does not stop commands, and they are hidden whenever they exist. The daemon **creates
  `<config>` and `<data>` at startup**, so the guards always apply: a folder that is missing
  cannot be guarded, and nothing else creates `<config>`, so a command could otherwise create it
  and write a `config.toml` of hooks or MCP servers that the daemon would then run. If a folder
  cannot be created (a read-only home, a file in the way), it is still recorded, so it counts as
  missing and every command in the OS and container tiers is refused with the same error
  instead of running without the guard.
- **macOS:** the arguments and environments of other processes are not readable; the process list is,
  so where they run `ps` and `pgrep` show a program's name without its arguments. This holds for the
  `os` tier only: under `policy` (the default where the OS sandbox is not available, as on Windows) a
  command can read the arguments and environments of your other programs, keys included. On Linux the
  `os` tier closes both too, except that with the Landlock backend, which the server image uses, a
  command can still read the arguments.
- **macOS:** Seatbelt works by path, so for every hidden path it also denies `file-write*` (which
  covers deleting or renaming it) and `file-link` (a hard link to a readable path), and it denies
  `file-write-unlink` on every folder around it, so the folder cannot be renamed away to carry
  the file to another path. A directory is denied by `subpath`, a file by `literal`.

**The configuration and data folders are read-only to commands (implemented):** hiding the
credentials is not enough when a session folder or a writable grant contains `<config>` and
`<data>` themselves (a workspace of `~`, or a grant over the app-data folders): a command could
write `config.toml` (adding a hook or an MCP server that the unconfined daemon then runs), plant a
plugin or an approval file, or read what the masks do not cover. The daemon therefore registers
both folders as guarded (`imperium_tools::guard_from_commands`), whatever the session:

- **What stays writable inside them:** only the folders the daemon registers as open
  (`imperium_tools::leave_writable_in_guards`): the workspaces root (`workspaces.root`, default
  `<data>/workspaces`, which holds the default sessions workspace and every session's scratch
  folder) and `<data>/worktrees` (auto-fix). A writable folder or grant anywhere else in a guarded
  folder stays read-only: all of `<config>` (a grant at `<config>/sub` cannot write), and
  `<data>` folders the daemon itself acts on, such as sessions, schedules, packs and approvals.
- **OS tier, Linux:** after the writable binds, every guarded folder that a writable path is,
  contains or is inside of is bound read-only; only then are the writable paths under an open
  folder bound writable again (after all guard binds, so another name for the same folder cannot
  cover them), then the read-only mount's `protected` folders and the credential masks follow.
  Writable paths, guards and open folders are compared and emitted under every name they have
  (a resolved link such as `/home` to `/var/home` as well as the configured one).
- **OS tier, macOS:** `file-write*` is denied under each guarded folder and allowed again under a
  writable path under an open folder, before the read-only and credential rules; names as above.
- **Container tier:** a guarded folder is never mounted writable and what it holds is never
  there:
  - a mounted folder or grant that contains a guarded folder or a hidden path gets an empty tmpfs
    over it at its path in the container (`--tmpfs /workspace/.config/imperium`), or for a hidden
    file `/dev/null` mounted read-only over it;
  - a mount that *is* a guarded folder (a grant of `<data>`), or is inside one outside the open
    folders (`<data>/sessions`, `<config>/sub`), is mounted `:ro`, with the hidden files and
    folders in it covered the same way;
  - a mount that is, or is inside, a hidden path (a grant of `<data>/remotes` or `<data>/ipc`) is
    replaced by an empty tmpfs: its content is never mounted;
  - no mount point is used twice, which a container runtime refuses: a cover is skipped where
    another mount or cover already has that path.
  A workspace inside the workspaces root mounts only itself, so nothing around it is there.
- The guard applies only to commands (and MCP servers and previews that run under a tier); tier 0
  runs with the user's own rights, as always. Reads of the guarded folders are not blocked in the
  OS tier beyond the credential list above: `config.toml` stays readable.

With the network shared (`isolation.network` is `true`, the default), bubblewrap cannot filter
one loopback port, so on Linux the daemon's TCP port stays **reachable but useless**: every
request needs the access token, which the command cannot read, and a connection without it is
refused with 401. `isolation.network = false` (`--unshare-net`) removes the port, and a command
cannot open the unix socket in either case. Remaining limits of the OS tier:

- It is not a confidentiality sandbox: the rest of the filesystem is readable, including the
  user's other secrets (`~/.ssh`, cloud credentials, browser profiles) and `config.toml`.
- **Abstract unix sockets stay reachable while the network is shared** (the default): X11's
  `@/tmp/.X11-unix/X0` socket, and the abstract address a session bus can also listen on, are in
  the network namespace, not the filesystem, so hiding the runtime folder does not close them. A
  command can then talk to the X server (keystrokes, screenshots) or a bus. Set
  `isolation.network = false` (`--unshare-net`) to close them; the daemon's TCP port goes with
  them.
- Sockets outside the runtime folder (under `/var/run` or the home folder) are not hidden. On
  macOS the runtime folder is not hidden and the login keychain stays reachable: it asks the
  user per item before it releases a secret another application stored.
- A path reachable under another name (a second bind mount of the data folder) is not masked.
- Windows has no OS tier, so commands fail there rather than running unsandboxed. The container
  tier mounts only the workspace, so none of these files are in it; with Docker Desktop its
  `host.docker.internal` reaches the host's loopback ports, again useless without the token.
- Phone and API listeners that start after the daemon (a settings change) are not added to the
  macOS port denial until the daemon restarts; both need credentials the command cannot read.

Anything that treats the OS tier as the place to run untrusted code, such as the plugin
marketplace's [threat model](plans/plugin-marketplace.md#threat-model) (case 3: approvals hold
against a confined agent within the limits above; [06](06-extensibility.md#plugin-marketplaces)), depends on this section: a plugin's
commands must not be able to turn into daemon calls. `crates/imperium-tools/tests/os_sandbox.rs`
runs a real sandbox in CI (Linux and macOS) to show that the endpoint file is unreadable, the
sockets cannot be opened, a hidden file cannot be renamed or linked out, and a workspace of the
home folder cannot write `<config>` or `<data>`.

### The CAS confinement profile (implemented in part)

`imperium_tools::confine` runs a built-in server that touches no workspace (the CAS maths
server) under a fixed allowlist profile. It is OS-sandbox technology, but it ignores the
session's `isolation.tier`, `isolation.network` and folders and starts from nothing, unlike the
commands' OS tier above, which starts from the whole filesystem read-only. The server and every
process it starts get read and execute access to one environment folder, a private temporary
folder and a minimal environment (`PATH` with the environment's own `bin` folder, `LANG`,
`TMPDIR`). They get no workspace, no network, no home folder, no `<config>` or `<data>` beyond the
environment folder and none of the launcher's environment.

- **Linux.** `bwrap` is the root-owned program the OS tier uses (`/usr/bin/bwrap`, `/bin/bwrap` or
  `/usr/local/bin/bwrap`, never `PATH`). It runs with `--unshare-all` (network, PID, IPC, UTS, cgroup and, where allowed, user),
  `--die-with-parent`, `--new-session` and `--clearenv`, with the minimal variables set after
  that. The environment folder is bound read-only at its own absolute path, `/usr`, `/lib`,
  `/lib64` and `/lib32` are bound as they exist (or recreated as the links of a merged `/usr`),
  `/proc` and `/dev` are fresh and `/tmp` is empty. Nothing from `/home` or `/etc` is mounted,
  and the working folder is `/`. A process can still run the programs in `/usr`; the CAS front
  narrows that with a Landlock rule on `execve` where the kernel has Landlock.
- **macOS.** `/usr/bin/env -i <minimal variables> /usr/bin/sandbox-exec -p <profile> -- <program>`,
  both by absolute path. The Seatbelt profile denies by default and allows `process-exec` and
  reads under the environment folder, reads of `/usr/lib` and `/System`, metadata of the folders
  above the environment and temporary folders (each as a `literal`), writes under the private
  temporary folder (and `/dev/null`), `process-fork`, `sysctl-read`, and signals and process
  information for processes in the same sandbox. Network access is denied. Seatbelt is inherited
  by every child, and `process-exec` outside the environment folder is denied.
- **Fails closed.** `available()` runs a trivial program in the sandbox and returns `Unavailable`
  with the reason when the launcher is missing or cannot unshare (Ubuntu 24.04 restricts
  unprivileged user namespaces through AppArmor unless `bwrap` has a profile). `launch()` never
  returns an unconfined command, and there is no setting that runs the server without the
  sandbox. The desktop `deb` and `rpm` packages depend on `bubblewrap`.
- **Tests.** `crates/imperium-tools/tests/confine.rs` runs a probe program under the profile
  on Linux, macOS and Windows. The CI `rust` job sets `IMPERIUM_REQUIRE_CONFINE=1` on all three
  runners, so an unavailable sandbox fails the tests. On Windows this includes failures to set
  up the AppContainer or grant it access to the test fixture. The
  probe and a copy of itself that it starts must fail to read a canary in the home folder, the
  workspace or the data folder, to write outside the temporary folder (the environment folder
  included), to connect to a loopback or
  internet TCP port, to open the daemon's socket and to see a canary environment variable, and
  must fail to start `/usr/bin/env` (on Linux where Landlock is enforced). The same probe run
  without the sandbox succeeds at all of them except the internet connection, which the baseline
  does not try (loopback is covered). The `confine (ubuntu-24.04)` job runs the same test
  on Ubuntu 24.04, where it must either work or report `Unavailable` with a reason.

- **Windows** (`imperium_tools::confine::windows`, the Win32 calls in
  `imperium_ipc::confine`). The daemon starts itself as `imperium-core confine --profile cas --
  <cpu s> <memory MiB> <wall s> <program> [args...]` (the launcher: nothing before `--` but
  `--profile cas`, and an unknown profile or any other argument is refused with exit status 64
  before anything starts). The launcher, which is outside the container:
  1. opens or creates the AppContainer profile `Imperium.Cas` with no capabilities, so no
     network (loopback included), no home folder and nothing else of the user's;
  2. creates the server's Job Object: kill on close, three active processes (the front, one
     worker and one spare; a worker in its own job nested in the server's counts
     against it and the launcher, outside the job, does not), a memory limit of twice the call's
     memory limit plus 512 MiB, every UI restriction and no error report for an unhandled exception;
  3. starts the front with `CreateProcessW` in the container and the job from its first
     instruction, unable to create processes (`PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY`),
     detached from any console, with a handle list of its standard handles and the two broker
     pipe ends, and an explicit environment (`PATH` of the interpreter's own folder, `LANG`,
     `SYSTEMROOT`, `TEMP` and `TMP` in the container's own folder, and the container's folders in
     `APPDATA`, `LOCALAPPDATA` and `USERPROFILE`, which an AppContainer launch rewrites and
     refuses to start without);
  4. serves the broker, and exits with the front's exit code. Killing the launcher closes the job
     and kills the front and every worker.

  The front cannot start a process, so it asks the **broker** for each worker over the pipe. The
  broker treats the front as hostile: its requests are the lines `spawn`, `arm <worker>` and
  `kill <worker>` of at most 64 bytes, and any other line (a path, an argument, another opcode, an
  extra field, a longer line, a PID instead of a worker id) closes the pipe and the launcher kills
  the server's job. Nothing in a request names a program, an argument, a variable or a limit: the
  broker builds the worker's command line (`-I -B -m imperium_cas.worker` and the limits), its
  environment and its limits from the launcher's own command line. It starts the worker in the
  same container with the same child-process policy, in its own job nested in the server's, with
  default limits (the call's limits plus a warm-up allowance of 30 s of CPU and 512 MiB) from its
  first instruction, and a handle list of that worker's own pipe ends, never the broker pipe; it
  hands the other pipe ends to the front with `DuplicateHandle`. `arm`, sent when the call is
  handed to the worker, sets the baseline (CPU used and committed memory so far plus the call's
  limits, never above the defaults, once per worker). A 50 ms poll of `GetProcessTimes` (user and
  kernel time) stops a worker one second past its CPU limit, with the job's own user-time limit as
  the backstop; the job's memory limit refuses the allocation; the broker's own wall clock counts
  from `arm`, plus one second so the front's own limit fires first, so a worker whose front never
  kills it still ends. A worker that is never armed has no wall clock but is stopped at the
  default CPU and memory limits. The broker reports each worker's exit to the front as `exit
  <worker> <code> <cpu|memory|wall|killed|none>`.

  The file access is a grant made at setup, not at launch: read and execute on the environment
  folder (inherited) for the container's own SID, never `ALL APPLICATION PACKAGES`. Every job
  sets `DIE_ON_UNHANDLED_EXCEPTION` and the launcher sets `SEM_NOGPFAULTERRORBOX`, so a worker
  that dies of an unhandled exception leaves no Windows Error Reporting dump of its memory (which
  holds the request). The front and every worker are created with a process and primary-thread
  access list of the launcher's user and the system only, with an `OWNER RIGHTS` entry that leaves
  their shared owner no more than reading that list, and while each is still suspended the
  launcher sets its token's default access list to the same entries, so the threads it starts
  later (the front's reply reader and run watchers) and the other objects it creates without a
  descriptor of their own get that list too. No AppContainer, the shared one included, can then
  open the front's process or any of its threads: a worker cannot take the front's handles (the
  broker pipe among them) with `PROCESS_DUP_HANDLE`, nor take over one of its threads with
  `THREAD_SET_CONTEXT`
  (`a_worker_cannot_open_the_front_to_duplicate_its_handles`,
  `a_worker_cannot_open_any_thread_of_the_front_one_started_after_launch_included`). Files are
  outside this: a file takes its folder's inherited entries, so the container's own folder
  (`Packages\<name>\AC`, where `LOCALAPPDATA`, `TEMP` and `TMP` point) stays writable to it. A
  confined process can no longer open its own process or threads by id. Residual:
  `abort()` and a fast fail (`__fastfail`, a failed `/GS` check,
  CPython's fatal error) skip that filter; `confine_an_aborting_worker_leaves_no_dump_or_error_report`
  checks them, and until it passes in Windows CI they are not claimed covered (the remedy is
  `WerAddExcludedApplication` for the managed interpreter). The launcher's ACTIVE_PROCESS_LIMIT
  of three is asserted by `tests/confine/windows.rs` in `imperium-tools`; it is claimed measured
  only once that test passes in Windows CI.
  `available()` opens the profile; `launch()` returns the launcher's command line and fails
  closed. The only `unsafe` code is in `imperium-ipc`.

#### The calculator's environment (implemented)

`imperium cas setup [--yes]`, `status` and `remove` manage `<data>/runtimes/cas`. Setup first shows
the size, the sources and the folder, and runs and downloads nothing before a yes (`--yes`, or `y`
at a terminal). It downloads the `uv` release pinned in `runtimes/cas.env`, checks its SHA-256 and
runs `uv sync --frozen --no-build --no-dev` with an environment built from an allow-list (proxy and
certificate variables; on Windows also the system and temporary folders). The environment is
`<digest>/{project,python,venv}`, the digest over the lock, the Python version, the `uv` version and
the platform; new calculator code alone rewrites `project/` without a download. Under the base
interpreter it writes `imperium_cas.pth` and the lock probe file `imperium-cas-probe`, on Windows
grants the CAS AppContainer read and execute on that folder, and writes `managed.json` last. A
failure removes the folder. A platform whose `uv` digest is missing from `runtimes/cas.env` is
refused; a test keeps all six filled.

#### Consent in the app

The first attended local session created over the user's own connection, with the calculator
never set up or answered, raises one `builtin.setup` approval naming the size, source and folder.
Phone, token, agent and server connections and headless, background, scheduled, remote and
evaluation sessions never raise it, a session whose rules or profile remove `cas` raises none, and
only the user answers it. A no is recorded; Remove forgets it. `cas.state`, `cas.setup` and
`cas.remove` (the last two user only) serve Settings -> Agents. A setup waits for another process
holding `setup.lock`; a failure or interruption is kept and shown until a retry or removal. An
approved environment that is out of date is rebuilt in the background when such a session starts,
with a notice.

#### The `cas` tool (implemented; offered only over a set-up environment)

One tool, `cas` (`function`: one of eleven, `args`), runs one calculation per call with the base
interpreter of that environment inside the CAS confinement, always with `--outer`. It reads only, so
it asks for no approval; deny rules and agent profiles still refuse it, and `tools.cas.enabled`
turns it off. A session is offered it when the environment is ready, the sandbox is available and
one `status` run inside it reports every protection; otherwise the session is told why, or, when
nothing is set up, `imperium cas status` says so. Evaluation sessions and remote machines are not
offered it. `crates/imperium-tools/src/cas_functions.json` is the package's own function listing,
checked in CI.

### Programs (`run_script`): the interpreter worker (implemented in part)

Code mode is **not reachable yet**: there is no
`run_script` tool and no setting. What exists is the worker that will run the programs, the
daemon-side driver and the interface the engine will drive it through, built and tested but not
wired into the engine. Every bundle and CLI package already carries the worker.

- **The worker** is `crates/imperium-script-worker` (binary `imperium-script`, shipped beside
  `imperium-core`, where the daemon looks for it): the Monty interpreter in a process of its own,
  one per program. Its protocol loop is Imperium's own, over `monty::MontyRun`; it serves one
  `Configure`, one program and the answers to that program's requests, and refuses everything else
  (type checking, dumps and loads, futures, a second program). Monty's type checker is not in it.
  The Monty crates are pinned to one release, exactly, in `runtimes/monty.env` and Imperium's
  `Cargo.lock`.
- **On Linux and macOS the worker confines itself before it reads any request**, and exits when
  any part cannot be applied (fail closed). First it closes every inherited file descriptor above
  2, and the driver starts it in an empty folder of its own. On Linux it sets `PR_SET_NO_NEW_PRIVS`,
  `RLIMIT_DATA` (twice the program's memory budget), Landlock where the kernel has it (no file
  access at all) and a seccomp allowlist: reads from stdin, writes to stdout and stderr, memory,
  futexes, clocks, `getrandom`, signals, exit, `kill` of itself and `clone` for threads only. Every
  other system call fails, `clone3` with `ENOSYS`; another architecture kills the process. When the
  daemon runs in a cgroup v2 delegated to its user, each worker also gets a cgroup of its own with
  `memory.max` at twice the budget. On macOS it calls `sandbox_init` with a profile that starts from
  `(deny default)` and allows reading its own binary and the system libraries and a few `sysctl`
  keys, so there is no file access, network, process creation or `mach-lookup` (no pasteboard).
  macOS enforces no memory limit on a process, so the daemon watches the worker's physical
  footprint (what macOS charges it, compressed and swapped memory included) and kills it past
  twice the budget (the program ends as out of memory).
- **On Windows the daemon confines the worker as it launches it**: suspended, with a restricted
  copy of its own token (no privilege but `SeChangeNotifyPrivilege`, bypass traverse checking;
  the Administrators group deny-only) at Low integrity, in an AppContainer with no capabilities
  (`Imperium.ScriptWorker`, a profile made once per user), in a job object (memory at twice the
  budget, one process, no breakaway, killed when the job closes, every UI restriction), with an
  environment of only the five folder variables an AppContainer launch needs (`APPDATA`,
  `LOCALAPPDATA`, `TEMP`, `TMP`, `USERPROFILE`, which the launch points at the container's own
  folder; it fails without them), and an empty working folder labelled Low outside Imperium's
  folders. It
  inherits no handle at all: the daemon opens the three pipe ends non-inheritable, duplicates them
  into the suspended worker and writes them as its standard handles, so no handle the daemon holds
  is ever inheritable by another process it starts. Only then does its thread run. The worker
  checks it is at Low integrity, holds no other privilege, is in an AppContainer and in a job, and
  refuses to run otherwise.
  - **The AppContainer** closes to the worker everything whose access list does not name its
    package SID or `ALL APPLICATION PACKAGES`: the user's own files and projects, the user's
    Credential Manager entries (a Low process outside a container can read them with `CredReadW`;
    the container cannot, and CI checks it), the network (no capability, loopback included) and
    the daemon's pipe and port. The daemon adds the package SID to two access lists only: read and
    execute on the worker's executable (unless something already grants it, as `Program Files`
    does for every container) and read on the worker's empty working folder.
    Every process makes or deletes a container profile under one per-user lock
    (`%LOCALAPPDATA%\imperium-appcontainer-profile.lock`): concurrent
    `CreateAppContainerProfile` calls can delete a profile that exists, and launches into it then
    fail until it is made again. A process that cannot take the lock does not start a worker.
  - **The labels**: so that a Low process cannot read what Imperium keeps, the daemon puts one
    inheritable Medium `NO_READ_UP` label on the data
    folder, the config folder and the environments' working folders (when `workspaces.root` puts
    them elsewhere), and again where the working folders move. It does this only once code mode is
    enabled (when `harness.code_mode` is on at start or is turned on), not on every
    start. Files and environments made later inherit it, and so does a file written beside and
    renamed over (the atomic-write pattern). The label does not stop a process in an AppContainer
    (it read labelled files whose access list let its container in), so the daemon also protects
    each of these folders' access lists from inheritance and removes every entry that lets the
    worker's container in (`ALL APPLICATION PACKAGES`, `ALL RESTRICTED APPLICATION PACKAGES` or
    the worker's package SID); what they hold, then and later, inherits no such entry. Another
    container's grant, such as the CAS container's read and execute on its runtime folder under
    the data folder, is kept. When the daemon sets a folder, a file in it that cannot take the
    label or still lets the worker's container in makes code mode unavailable, and the reason names
    the file. The daemon writes while it labels, and a file written before the folder had its
    label and renamed while the label was passed down is missed by that, so the check labels a
    file it finds with no label at all, and walks again (at most three times in all) when it
    did so or a file was renamed under it. A folder already labelled and closed is only read, itself, so an entry added later
    to a file inside it is not noticed until the folder is set again. While the folders are being
    labelled (after a move of the working folders, say), no worker starts. When the labelling
    cannot start at all, code mode is unavailable until the daemon restarts. When the labelling panics, code mode is unavailable until the same folders are labelled by a later call, or until a restarted daemon labels them.
  - **Residual: a file moved in keeps its old descriptor.** A file *moved* (renamed) into a
    labelled folder from elsewhere on the same volume keeps the security descriptor it had: no
    label, and the access list of where it came from. The worker can read it only if that old
    access list lets its container in (a file from under `Program Files` or `Windows`, say); a
    file from the user's own folders stays closed to it. Copies and new files are covered. The
    daemon does not sweep its folders to relabel such files before each program: the walk would
    cost a pass over every file in the data folder per program, and the container already closes
    the files a move from the user's folders brings.
  - **Residual: the container's folder is shared.** Every worker runs in the one container, whose
    folder (`%LOCALAPPDATA%\Packages\imperium.scriptworker\AC`, where the folder variables point)
    is writable by it and outlives each run, so an escaped program can leave files there for a
    later program to read. It holds only what escaped programs wrote.
  - **Residual: the workers share one container identity.** All workers of a user run as the one
    AppContainer, so programs that have escaped the interpreter in different sessions can exchange
    or leave data through that container's folder, registry area and named objects, and use disk
    space there. This gives no access to a worker that has not been escaped: a worker's process
    and threads are open to the daemon's user and the system only, and their access lists hold an
    `OWNER RIGHTS` entry, so another worker, which has the same owner, cannot change them.
  What remains after an escape from the interpreter on Windows (reading a file an access list
  opens to every container, the shared container folder, registry area and named objects, CPU and
  memory up to the job's limits) is an accepted risk.
- **The driver** is `crates/imperium-script`. It refuses a program that names `eval` or `exec`
  before any worker starts (hygiene, not a boundary: every host effect still passes through
  dispatch). It starts one worker per program, accepts only the events of its allowlist
  (anything else kills the worker), answers every OS call with an error, counts every suspension
  against `script_suspensions` and ends the program with `AbortFeed` past it, times out a worker
  that stops answering, and kills the worker when the program ends. `Launcher::check` starts a
  worker on an empty program to say whether code mode can run here, and why not.
- **The engine's side** is a pair of traits, `ScriptRunner` and `ScriptProgram`, with a fake
  runner that replays scripted events (including ones a real worker never sends) for the engine's
  tests, and a handle table that re-checks the name of every call a program makes at call time: a
  program that calls a bare name reaches the host with no lookup before it.

### Environment runtimes (implemented)

An [environment's runtime](14-projects-and-automation.md#runtimes-implemented) can move a
session's tools off this machine. With a remote runtime the workspace's folders are POSIX paths
inside it, and every file and command tool is a short `sh -c` script run through the runtime's
own client, so the runtime needs nothing but a POSIX shell:

- **Docker container** (`docker` with `container`): `docker exec -i -w <folder> -- <container> sh -c …`.
- **WSL** (`wsl` with `distro`, Windows only): `wsl.exe -d <distro> --cd <folder> --exec sh -c …`
  (`--exec` hands the script to `sh` as one argument; after a plain `--`, wsl.exe would join the
  arguments for the login shell). Windows paths given as folders or to tools (`C:\work\app`,
  `\\wsl$\<distro>\…`) are translated (`/mnt/c/work/app`).
- **SSH** (`ssh` with `host`): `ssh -o BatchMode=yes -T [-p port] -- <host> "sh -c 'cd <folder> && …'"`
  with the system client, so `~/.ssh/config` aliases, keys, and agents apply and no password is
  ever asked for. `user@host:port` is split into the destination and `-p`.

`read_file` runs `cat`, `write_file` runs `mkdir -p` and `cat >` with the content on standard
input (so any bytes survive), `edit_file` reads and writes the same way, and `list_dir` runs
`ls -1Ap`. Paths are resolved against the working directory and checked against the folders as
written (after resolving `.` and `..`); links inside the runtime are not followed from here.
`run_command` reports the exit code, output, and errors as on this machine, and the session's
isolation reads `runtime · ssh <host>` (or the container or distribution). A Docker **image**
without a container is the container tier above with the environment's local folders mounted
(network per `isolation.network`). The permission prompts and approvals are unchanged; hooks still run on this
machine (in its temporary folder).

**Worktrees:** a session can be started on git worktrees of its environment's repositories so
its edits stay apart from the user's checkout; see
[worktrees](14-projects-and-automation.md#worktrees). The sandbox is then the worktrees (and
any folders outside git). Otherwise an environment's local sessions also get the git worktrees of their
folders' repositories (discovered from git's records, checked to point back at the repository,
and looked up again when a path falls outside everything else), as writable as the folders,
under the same path checks, with deny rules still winning; the environment's **Project
worktrees** switch turns this off. A writer subagent (`spawn_agent` with `access: "write"`)
works only in worktrees made for it, with the session's grants, permission rules (absolute
path rules for the root's paths match the same file in its worktree) and sandbox tier
unchanged, the project worktrees closed to it, its hooks run in its worktree, and tools tied to
the session's folders (the preview) not offered, so its file edits stay out of the root's checkout
until the root merges its branch (the confinement is of the file tools: commands and MCP tools
follow the permission mode and the safety floor, not the worktree)
([parallel writers](14-projects-and-automation.md#worktrees)).

| Tier            | Boundary                                                                     | Protects against                                    | Does not protect against                           |
| --------------- | ---------------------------------------------------------------------------- | --------------------------------------------------- | -------------------------------------------------- |
| 0 — Policy      | Daemon refuses built-in file tools outside allowed roots and grants, and writes under read-only grants | Model mistakes with built-in tools                  | Code run through `exec`, which has the user's full rights |
| 1 — OS sandbox  | Linux: Landlock + seccomp (bubblewrap); macOS: Seatbelt profile; Windows: AppContainer / restricted token (best effort) | Executed code reaching files outside allowed roots, optional network block, and the daemon's own credentials and socket | Kernel or sandbox escapes; the user's other readable files; the daemon's TCP port while the network is shared (it needs the hidden token); Windows has no OS tier |
| 2 — Container   | Docker/Podman container with only the workspace mounted                      | Executed code affecting the host                    | Container escapes; mounted folders are writable    |
| 3 — Remote      | Separate machine over SSH                                                    | Anything on the local machine                       | The remote machine itself                          |

- Tier 0 is always on. Higher tiers are opt-in per session or forced by policy (for example,
  "always use a container for `exec` from subagents running hosted models").
- Container images are user-selectable; a default dev image ships with common toolchains.
- GPU access inside containers uses the NVIDIA container toolkit / ROCm devices where available.

## Throwaway sandbox (implemented in part)

The throwaway sandbox runs a command against a private, disposable copy of a folder (crate
`imperium-sandbox`). Unlike the `os` tier it starts from nothing: the system's program folders
read-only, a minimal `/dev` and `/proc`, the run's own `workspace/` and `home/`, its `tmp/` as
`/tmp`, and only the read grants the caller named. The caller's home, `~/.ssh`, Imperium's
configuration and data folders, other runs' folders and the runtime folder do not exist in it.
The network is off, the environment is built from nothing (no variable of the parent is
inherited; secret-shaped names are refused), and the copy leaves out the files the safety floor
guards as secrets. The run folder is deleted when the run ends; a crash leaves it for the next
sweep.

**Linux (bubblewrap, implemented).** `bwrap --unshare-all --die-with-parent --new-session
--cap-drop ALL`, with the allow-list binds above; bubblewrap 0.8 and later also get
`--unshare-user --disable-userns`. bubblewrap is the root-owned program at
`/usr/bin/bwrap`, `/bin/bwrap` or `/usr/local/bin/bwrap`, never one on `PATH`
(`IMPERIUM_SANDBOX_BWRAP` names it outright), and `status` says which. A bubblewrap inside the workspace, the current folder or the run root, or one that
its group or others can change, is refused and never run, and the probe proves confinement (a
file in the run folder must not be visible inside) rather than that something started. On x86_64
and aarch64, every version runs the command under a seccomp program that fails `clone` and
`unshare` asking for a new user namespace (`EPERM`; the only guard on bubblewrap older than 0.8),
`clone3` (`ENOSYS`), the key store calls, `bpf`, `perf_event_open`, `userfaultfd` and
`io_uring_setup` (`EPERM`), the `TIOCSTI` and `TIOCLINUX` `ioctl`s (`EPERM`), and on x86_64 every
x32 call (`ENOSYS`), so none is reached under its x32 number. Bubblewrap is started through the
host's `/bin/sh`, which sets `RLIMIT_FSIZE` to the disk cap (a write past it fails with `EFBIG`),
ignores `SIGXFSZ`, and opens the seccomp program on the descriptor bubblewrap reads; every other
descriptor above 2 is closed before it starts, so the command gets the standard streams alone. A
read grant that is, holds or lies under `/proc`, `/sys`, `/dev`, `/run`, `/var/run` or `/tmp`, or
that is a socket or another special file, is refused. The memory and process caps come from the
cap unit the command starts in (above), and a timeout stops the whole tree. The disk cap bounds
runaway growth rather than keeping an exact quota: one file is held to it as it is written, and
the run folder's total is read every two seconds (`limit: disk`), counting at least 4 KiB for each
file and folder, so a command can pass it by what it writes between two reads; a folder in the
run the command made unreadable (`chmod 300`) counts as past the cap, and the folder's removal
restores its owner's permissions first, without following a link. The run folder must not be under `/tmp`, which the
sandbox replaces with the run's own `tmp/`; it defaults to `$XDG_CACHE_HOME/imperium-sandbox`
(else `~/.cache/imperium-sandbox`). Without a delegated
cgroup the fallback poll watches the unit's process group, which bubblewrap's new session leaves,
so the process and task caps are enforced only with a delegated cgroup (the memory cap's
`RLIMIT_DATA` holds either way). macOS and Windows have their own backends (below).

```text
imperium sandbox exec [--workspace <dir>] [--network off|on] [--read <path>]... [--env <NAME>]...
                      [--exclude <glob>]... [--include-secret <path>]... [--max-copy-mb <N>]
                      [--disk-mb <N>] [--memory-mb <N>] [--processes <N>] [--timeout-s <N>]
                      [--backend auto|bwrap|container] [--apply] -- <program> [<arg>...]
imperium sandbox status [--json]
```

`exec` runs one argv (no shell) in the current folder's place in a copy of `--workspace`. Standard
input, output and error pass through; the exit code is the program's, 124 on a timeout, 125 when
the sandbox could not be made (the reason on stderr, such as `bubblewrap missing`), 99 when a cap
or the disk limit stopped it (as `imperium limit` reports a cap; not 137, which a command a person
killed also ends with). A cap this machine cannot enforce, and why the caps fell back from a
delegated cgroup, are said on stderr. `--network on` shares the host's network namespace whole,
so the host's abstract Unix sockets (an X11 display's, a D-Bus bus's) become reachable too. `--apply` writes the copy's changes back, never under `.git/`, never
a link, never a path the safety floor guards, and a file the host changed meanwhile is left alone
and listed. The escape suite is `crates/imperium-sandbox/tests/escape.rs`; CI sets
`IMPERIUM_REQUIRE_THROWAWAY=1` on Linux, macOS and (for the escape suite and the headless tests)
Windows so a missing backend fails rather than skips. Ubuntu 24.04
and later restrict unprivileged user namespaces through AppArmor
(`kernel.apparmor_restrict_unprivileged_userns=1`), so bubblewrap cannot set up its namespaces
there: `status` reports the backend unavailable with "user namespaces refused", and `exec` exits
125. Setting that sysctl to 0 (or an AppArmor profile that allows `userns` for `bwrap`) makes it
available; CI's `sandbox-noble` job runs the suite both ways. Headless runs (`imperium run
--headless`) use this machine's backend (bubblewrap, Seatbelt or the AppContainer), the same one
`sandbox exec` and `status` take: the daemon makes one run folder per evaluation session and runs
every command of the session under `Sandbox::Throwaway`, which builds the backend's command for
the copy and never falls back to an unconfined one. The command runs in the shell an unsandboxed
`run_command` uses (`sh -c`; `cmd /C` on Windows). On Windows each command starts through the
daemon's own program, so a program that embeds the daemon without being a launcher has no backend
and refuses every command; see docs/03-agent-engine.md, "Headless runs
start no process on the host". Every evaluation session works in the copy unless it asked for
`--sandbox none`; an ordinary session never does, whatever its harness reads from
`eval.is_headless`.

**Container backend** (Linux and macOS; only with `--backend container`, `auto` never picks it).
The command runs in `<runtime> run --rm --pull never` with `isolation.container_runtime` and
`isolation.container_image` from your own configuration, never the project's. It mounts only the
run's `workspace/`, `home/` and `tmp/` (at their host paths), gets the built environment alone, runs
as you with `--cap-drop ALL` and `no-new-privileges`, takes the memory, process and CPU caps as the
container's own limits, and has `--network none` unless `--network on`, which puts it on the
runtime's default network (an outside address is reachable, the host's loopback is not). It refuses,
and never runs on the host, without a runtime, without `isolation.container_image` set by you (the
built-in default does not count), with an image that is not present locally (nothing is pulled),
with a `--read` grant, on Windows, or on a server (`daemon.server`). A timeout, a disk-cap stop or
Ctrl+C removes the container by name (`rm -f`); a killed `imperium` process (SIGKILL, SIGTERM) does
not. A memory cap reached inside the container shows as the program's exit code (137), not 99.
`--network on` differs by backend: bubblewrap and Seatbelt share the host's network, loopback
included; on Windows an outside address is no longer refused but the host's loopback stays
unreachable. The tests are `crates/imperium-sandbox/tests/container.rs` and
`crates/imperium-cli/tests/sandbox_container.rs`; CI's Linux job sets
`IMPERIUM_REQUIRE_CONTAINER=1`.

`--backend auto`, `status` and headless runs choose by operating system: bubblewrap on Linux,
Seatbelt on macOS, the AppContainer on Windows. Where its probe fails, `--sandbox require` refuses
the run before any model call, `auto` refuses every command with the reason, and no command runs
unconfined.

**macOS.** Seatbelt (`sandbox-exec`) with a profile that denies by default. A command reads the
system's program folders (`/usr`, `/bin`, `/sbin`, `/System`, `/Library` without its keychains,
`/private/etc`, `/opt/homebrew`), its run's `workspace/`, `home/` and `tmp/`, and the read grants.
It writes only those three run folders, and cannot remove or replace the folders themselves; one
that is no longer the run's own plain folder refuses the next command. It cannot reach the network,
the keychain, or the arguments and environment of processes outside its sandbox. The memory and
process caps are a poll of the process tree; one file is held to the disk cap by `RLIMIT_FSIZE`.
There is no private `/tmp` (programs should use `TMPDIR`), POSIX semaphores and shared memory are
refused (Python's `multiprocessing` locks need them), and with a full Xcode selected `/usr/bin/git`
and `/usr/bin/python3` lead into the Xcode app: use Homebrew's, or grant the app as a read grant.
The Mach service allowed is `com.apple.system.opendirectoryd.libinfo` (`getpwuid`); with the
network on, also `com.apple.SystemConfiguration.DNSConfiguration` and
`com.apple.SystemConfiguration.configd`.

**Windows.** Commands run in the AppContainer `Imperium.Sandbox` at Low integrity, without network
capabilities. Only the run's own capability opens its folder and its processes. Where Windows
refuses that, each run gets an AppContainer profile of its own, deleted with the run. A profile left
half made, its folder there and unknown to Windows, is deleted with that folder and made again;
the sandbox keeps nothing in it. A tool chain
installed for one user, such as Python under `%LOCALAPPDATA%`, is closed to the sandbox: its folder
is opened once with the `icacls` command the refusal prints, then named as a read grant
(`--sandbox-read` on a headless run, `--read` on `sandbox exec`). Without one, only the system's
own programs (`cmd`, `curl` and the rest of `System32`) and those under Program Files are
there. The disk
cap is only the two-second poll, with no per-file limit. The process cap counts the launcher. With
the network on, the host's own loopback stays closed. The job has no UI restrictions, so the
clipboard relies on the AppContainer alone. Runs share the container's registry keys and named
objects. A command can make a folder that denies even its owner; that run folder stays until an
administrator removes it.

## Resource caps (implemented in part)

Imperium puts a **cap unit** around the processes it starts: a process tree with a memory cap, a
process cap and an optional CPU cap, enforced by the OS where the OS can (a Job Object on Windows,
a delegated cgroup v2 on Linux) and by a poll of the tree where it cannot (macOS, and Linux with
no delegated cgroup, which also sets `RLIMIT_DATA`). The crate is `imperium-limits`.

Resource caps apply to **commands, MCP servers, hooks, browsers, the daemon's git and `gh`
helpers, and local model servers**. On Windows, enabled browser caps use a resource job attached
before browser code runs. With caps off, the browser still uses a kill-on-close job. On Linux
and macOS the browser tracks its process tree through the platform's unit. What is not done yet is listed under
[What stays open](#what-stays-open).

- **Terminals (the crate side).** `imperium-pty` can adopt a terminal's shell into a `terminal`
  unit right after it starts (`Spec::limits`, through `Limits::adopt`): the unit has **no caps**
  (the user's own terminals are not capped), sits outside the total and every session, and is
  what ends the terminal's tree (the Job Object on Windows; on Linux the supervisor ends a
  stubborn tree with `cgroup.kill` of the unit where a cgroup is delegated, and keeps its walk of
  `/proc` as the fallback). A terminal created on, or typed into by, a connection that did not
  pass the desktop gate is switched to the `command` caps **where it is** (`Pty::set_caps`: the
  job's or cgroup's limits are set in place, nothing is moved): it then counts in its session's
  aggregate (`Limits::adopted_session_memory`, added by the daemon, since the OS does not hold it
  in the session) and is listed by `Limits::adopted_capped` for the watchdog. The daemon wires
  this: only the production desktop gate (`TerminalGate::is_desktop_gate`) leaves a terminal
  uncapped; a terminal opened or typed into through any other gate is capped at that moment.
  In `enforce` mode that fails closed (a terminal with no unit, or whose caps are refused, or a
  daemon whose settings say `enforce` but whose cap state failed to start, is not opened and its input is refused); in `warn` or `off` mode it is flagged and logged once,
  and raising the mode later applies to terminals reached afterwards, not to ones already
  flagged. The watchdog may stop such a terminal and never a gated one. Still to come: the daemon
  stopping a session's largest unit when the aggregate (including these terminals) is over.
- **MCP servers, hooks, the browser and helpers.** A stdio MCP server starts in a unit of the
  `mcp` class with the `limits.mcp` caps, or the caps the user set for it by name
  (`limits.mcp.servers."<name>"`, wherever the server is defined; a plugin's servers carry the
  plugin's name as a prefix, `<plugin>_<server>`). A local stdio connector in your user file
  may set `mcp.servers.<name>.limits.memory_mb` and `.processes`. For each field, the daemon
  uses the inline value first, then the user cap by name, then the class default. Plugins and
  repositories receive an ignored-field warning when they supply inline caps. A call in flight when a cap stops the
  server fails with the cap's own text (taken from the process the call talked to, even when
  another call has started the server again meanwhile); the next call starts the server again,
  at most three times in 10 minutes. The stop after the third restart is the last: the server
  then stays failed, for good and not for another window, until the session starts it again. A
  start a cap stopped is reported as `failed: memory limit ...` in the failures of connecting;
  the local user's `mcp.list` also reports that stop as `failed: memory limit`. For a name
  active in several sessions, a cap failure takes precedence over a working connection. The
  summary contains no session IDs, paths, or process diagnostics. A command hook runs in a unit
  of the `hook` class (`limits.hooks`); a cap that stops it is a hook failure with the limit in
  the reason, and a plugin hook keeps its cleared environment behind a Linux unit's launcher.
  The browser runs in a `browser` unit (`limits.browser`). On Unix the debugger pipe is
  placed at descriptors 3 and 4 after the unit's launcher. Windows attaches the real browser to
  its resource job before it resumes, with the same private pipe inheritance. Closing a browser
  retires its debugger and stops the tree immediately. Shutdown waits for cleanup, and a
  profile is kept locked (a throwaway one stays on disk) while the tree's exit cannot be
  confirmed. Each later browser start checks again and releases the profile once the exit is
  confirmed; nothing is stopped or released on a guess. On Windows the job's own process count is not enough,
  because it drops before the processes are gone: the daemon takes a handle to every process of
  the job before it ends the job, and confirms only when all of them are signalled and none is
  left in the system's process list. It waits up to 30 seconds for that (5 on Linux and macOS). If a polled cap applies and the daemon
  cannot measure a known member, it reports `unmeasured` and attempts to stop the unit. A child
  that has exited and is not reaped yet uses nothing and does not count as unmeasured. The
  Linux fallback accepts an empty process census only when the original process group has
  cleared, or when two reads in a row find only the same exited, unreaped processes in it (a
  container whose PID 1 does not reap). A process it cannot read (`/proc` mounted with
  `hidepid=1`) blocks the confirmation only if it could be a member: it is in the group, or the
  daemon's user may signal it and it was not there before the browser started. A daemon that
  cannot set up cap units refuses MCP servers and the browser under `limits.mode = "enforce"`
  ([configuration](10-configuration.md)). Every git and `gh` the daemon runs (its own git in
  `safe_git`, checkpoints, merges, writer commits, reviews and pull requests, and the GitHub
  crate's) runs in an `internal` unit (`limits.internal`) when the daemon has caps. Extension
  installs run in `command` units. These units count against the total and have no session
  aggregate.
- **The built-in reference server (`lookup`).** Its unit class is `lookup`: 1 GiB of memory, 4
  processes (the launcher or `bwrap` plus the server), 256 Linux tasks, below-normal priority and,
  on macOS, the short poll. The settings are `limits.lookup.memory_mb`, `.processes` and
  `.cpu_percent`. A server spec names the class itself (`ServerSpec::cap_class`); a configured,
  plugin or project server cannot, and keeps the `mcp` class. A daemon that cannot set up cap
  units refuses it under `limits.mode = "enforce"`, as it does MCP servers. That the server starts
  no child process is not enforced by this unit.
- **The source test.** `crates/imperium-limits/tests/spawn_sites.rs` lists every file of the
  workspace that names a process API (`Command::new`, `process::Command`, an alias such as
  `Command as C`, `tokio::process`, `CreateProcess`, `openpty`, ...) in production code, with
  the number of such lines and the reason it is allowed: it builds the command for a unit, is a
  one-shot probe or opener, is the user's own CLI, or belongs to a later stage. The Windows
  browser entry records the suspended holder and the real process's admission to its job. A new spawn in a new file, and a second one in a listed file,
  both change a count and fail the test; code in a trailing `#[cfg(test)] mod` is not counted.
  It matches on names, so a process started through a path none of them names (a re-export, a
  macro) still needs a reviewer.
- **Model servers.** llama.cpp, `cursus-server`, whisper and vLLM (native, Docker or WSL2) follow
  `limits.models.mode` (default `warn`), not `limits.mode`, and their units sit outside the total.
  The memory cap is one and a half times the planner's estimate plus `limits.models.margin_mb`, at
  most the machine's memory less the watchdog's reserve. `enforce` does not start a server without
  cap units or an estimate; a container or WSL2 server the cap cannot be put on is polled against
  it and a crossing is reported. `warn` enforces nothing and reports a crossing once.
- **Commands.** A foreground or background `run_command`, a scheduled command and an
  environment runtime's client (`docker exec`, `wsl.exe`, `ssh`) start inside a unit with the
  `commands` caps (or the environment's own, `limits.environments."<id>".commands.*`), nested
  under the session's aggregate and the total. A runtime client counts against the session and
  environment of the workspace that started it; a scheduled command in an environment gets the
  environment's caps and no session. A session's units count together against
  `limits.session.*`. A command a cap stops, and everything it started, is stopped, and the
  agent is told which cap, its value, the peak and the setting that raises it ("it cannot be
  raised from here"); a background command's completion notice says the same, and clients get a
  `resource.limited` notification (protocol 0.83), also `near_limit` once a command reaches 80% of
  its memory cap. A foreground command that times out is stopped with its whole tree. Processes a
  foreground command leaves running stay in its unit, still capped, until the session ends, and
  its result names them; start anything meant to outlive a command as a background command. When
  a session ends its aggregate is removed.
- **The OS tier.** A bubblewrap or Seatbelt command runs in its unit as any other; the unit's
  cgroup files are read-only inside the sandbox, so the command cannot raise its own caps. With
  the Landlock backend the unit's launcher first joins the unit and then applies the command's
  Landlock ruleset itself before it runs the command, so the command is both capped and confined;
  a kernel that cannot enforce the ruleset refuses the command, which never runs unconfined.
- **Warn mode.** No enforced limit is set anywhere: the unit, the session's aggregate and the
  total have no cap, and a container gets no cap flags. A command past its memory cap, or a
  session's commands together past the session's, is only reported (`warned`). Switching
  `limits.mode` applies to the aggregates at once.
- **A session's aggregate** is removed when the session's last workspace goes away, unless the
  session was loaded again meanwhile: the newer load owns it then.
- **Notices.** `resource.limited` goes to the user's own clients, not to a paired phone (it
  carries the command line).
- **Containers.** The container tier adds `--memory`, `--memory-swap` and `--pids-limit` (and
  `--cpus` with a CPU cap) to `docker run`. A container counts against its session at its cap
  while it runs: one whose cap does not fit in what its session has left (its commands' use and
  its other containers' caps) is refused (`refused_start`), and the session's own memory cap is
  lowered by as much until it ends; a command a session cap stops is told how much of the cap
  running containers hold. Every run writes `--cidfile`, in a folder private to the daemon
  (0700, under `$XDG_RUNTIME_DIR` or the temporary folder); unless the client exited 0 (so
  `--rm` ran), the container is removed by that ID (`docker rm -f`): a command that failed, timed
  out, was stopped or hit a cap, or whose client was killed from outside. Its share of the
  session is given back only once it is gone, and the daemon waits briefly for removals still
  running when it shuts down. A rootless runtime that cannot apply the flags
  (its `info` reports no memory or pids limit support) runs the container without them, the
  result says "limits not enforced by the container runtime", and the container is polled with
  `stats` every 10 s instead, as it is in warn mode.
- If a unit cannot be made, the command does not run (`refused_start`); a program that cannot
  start reports its own error.

- **Settings.** A `[limits]` section of the user config ([10](10-configuration.md#implemented-settings)).
  Values are `"auto"` or a number of MiB (processes: a number); below 64 MiB, 8 processes or 5%
  CPU is refused when saved. `auto` is a quarter of RAM between 2 and 16 GiB for commands, 2 GiB
  for MCP servers and hooks and daemon tools, 4 GiB for the browser, half of RAM (at most 48 GiB)
  for a session and 75% of RAM less the watchdog's reserve for the total; the reserve is 8% of
  RAM, at least 2 GiB. The session's and the total's `auto` are never under 2 GiB, also when the
  memory cannot be read. Linux counts tasks (threads included), so its task cap is a multiple of
  the process cap.
- **Low-memory watchdog.** While `limits.watchdog.enabled` is on, the daemon samples free memory every
  second (every 250 ms below twice the reserve). Below the reserve it stops the process trees it
  started, lowest value first, and never the daemon, other programs, or your own terminals (except one
  reached from outside the desktop gate, which is capped like a command). If stopping does not help, it
  treats the cause as external and acts only when memory is critical. It acts in warn mode too.
- **Only the user raises a cap.** Your own `config.toml` and the app layer can raise one. A
  project's `.imperium/config.toml` and an `IMPERIUM_LIMITS__*` variable can only lower one: a
  value that is higher once resolved against this machine's memory, a `limits.mode` further
  from `enforce`, the watchdog turned off or its reserve lowered is ignored and named
  (`imperium env config`, `config explain`). An agent's `imperium config set limits.…` asks every
  time (the safety floor), `limits.mode` (or the whole `limits` table) is refused outright, and
  the daemon answers a change of any `limits` key only to a process of your own on the local
  socket. A daemon started on demand (`--exit-when-idle`) ignores `IMPERIUM_CGROUP_ROOT`, and the
  CLI's and the desktop's on-demand starts remove it and `IMPERIUM_LIMITS__*` from its
  environment. This is a guard, not a boundary, against a command with your own rights: it can
  edit `config.toml` or write its cgroup's files. That is detected, not prevented: the daemon
  records every raised cap and every changed `limits.mode`, from any source, in
  `<data>/limits-journal.json` (shown by `imperium limits status`), and notices a settings file
  changed while it runs within five seconds. A change applies to units started afterwards.
- **The daemon's cgroup (Linux).** Before it takes its lock, the daemon looks for a delegated
  subtree: the cgroup it is already in, if that is delegated and holds only it; else a transient
  scope the user's systemd manager moves it into (`busctl --user`, at most 1.5 s, then the scope
  is stopped and the daemon decides once); else `IMPERIUM_CGROUP_ROOT`, a subtree an administrator
  delegated. The subtree must be on cgroup2 under `/sys/fs/cgroup`, owned by the daemon's user
  (never root), list `memory` and `pids`, and be shared with no other process; everything is done
  on an opened directory and read back. A daemon inside an Imperium unit (an ancestor holds both
  an `imperium-daemon` and a `total` child) does not move. Otherwise it falls back to rlimits and
  the poll. The mechanism and root are recorded at every start.
- **`imperium limits status`** prints the mechanism (`cgroup`, `rlimit + poll`, `job` or `poll`),
  the cgroup root and how it was found, why earlier steps were not used, what this host cannot
  enforce, and the effective caps; `--json` prints the same as data.
- **The launcher.** `imperium-core limit --memory 4G [--processes N] [--tasks N] [--cpu P] --
  <command>` (and the small `imperium-limit` binary of `imperium-limits`) runs one command in a
  unit and returns its exit code, 99 when a cap stopped it (not 137, which is a command that was killed), 128 plus the number of a signal that ended the launcher, 125 when it could not start inside
  its unit. It does not `exec`: it stays as the parent (so the poll has something to run in) and
  forwards Ctrl+C and termination. `scripts/limited.sh` wraps it for the repository's own checks:
  the pytest runs of `scripts/check-python.sh` get 4 GiB (`IMPERIUM_TEST_MEMORY_MB`), and
  `scripts/check-rust.sh` runs in half of RAM, at most 32 GiB, outside CI
  (`IMPERIUM_RUST_MEMORY_MB`; CI sets none). A unit cannot exceed the unit it runs in, so an
  agent running a script gets the smaller cap of its command. On Linux the launcher looks for its
  cgroup the way the daemon does, so it honours `IMPERIUM_CGROUP_ROOT` (it is never started on
  demand).
- **Known escapes.** The caps guard against accidents and processes not written to evade them.
  A command with your own rights can reach your systemd user bus (`systemd-run --user` starts a
  process outside every unit) and can write the unit's cgroup files, and it can edit
  `config.toml`; the last is recorded, the others are not prevented. The OS and container tiers
  hide the bus and mount the cgroup tree read-only, which is what makes the caps a boundary
  there. On a server (`daemon.server`) nobody can be told from a person, so the token holder
  changes `limits.*` and `hardware.ram_mb` like any other widening setting.
- **`hardware.ram_mb`** is the memory every `auto` cap is a share of, so a larger value raises
  them all: it is user-only like `limits.*`, and an `IMPERIUM_HARDWARE__RAM_MB` variable may only
  lower it.

### Spawn time

`crates/imperium-limits/tests/spawn_time.rs` (ignored by default) times a process from its start to
its exit without a unit and in one, and a command hook the same way, reported separately: hooks run
on every tool call, so their overhead is the one a user feels. CI's `limits` job runs it on Linux (in
a delegated cgroup), Windows and macOS and prints one `MEASURE spawn_time` line per case. It sets no
bound.

No host's numbers are recorded here yet: the measurement was added without being run. Record the
median and 95th percentile of each case, per OS and mechanism, from the first CI run that has them.

### Moving model caps to `enforce`

`limits.models.mode` defaults to `warn`. It moves to `enforce` only when both are in hand:

1. the measurements on each OS (the spawn times above, and a model's real peak against its cap), and
2. one week of `warn` notices from real use in which no notice would have stopped a server that
   was working.

The move is then a one-line change of the default, made on its own.

### What stays open

- The daemon does not yet stop a session's largest unit when the aggregate, including terminals
  capped from outside the desktop gate, is over its cap.
- CAS sidecar caps are resolved and reported, not applied.
- Runtime installs, checks and probes of the local runtimes (the rows marked open below) and the
  daemon's container and `wsl.exe` control calls start outside a unit.
- `limits.models.mode` stays `warn` until the evidence above exists.
- The spawn times are not recorded here yet.

### Spawn site review record

The builder of the cap work read this list against the code (by reading, without running it): every
entry of `crates/imperium-limits/tests/spawn_sites.rs` with the class of the unit that holds what it
starts, or why it has no cap. A test there fails when an entry is missing here. The review of the
combined change is separate.

| Entry | Class, or why no cap |
| ----- | -------------------- |
| `apps/desktop/src-tauri/src/browser.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `apps/desktop/src-tauri/src/daemon.rs` | no cap: the user's own CLI, client or desktop process |
| `apps/desktop/src-tauri/src/remote_servers/ssh.rs` | no cap: the user's own CLI, client or desktop process |
| `apps/desktop/src-tauri/src/reveal.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-cli/src/commands/update/install.rs` | no cap: the user's own CLI, client or desktop process |
| `crates/imperium-cli/src/pack.rs` | no cap: the user's own CLI, client or desktop process |
| `crates/imperium-cli/src/pet.rs` | no cap: the user's own CLI, client or desktop process |
| `crates/imperium-cli/src/remote.rs` | no cap: the user's own CLI, client or desktop process |
| `crates/imperium-client/src/launch.rs` | no cap: the user's own CLI, client or desktop process |
| `crates/imperium-config/src/autostart.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-core/src/autofix/git_fixture.rs` | no cap: test code only |
| `crates/imperium-core/src/autofix/review/parent_folder_tests.rs` | no cap: test code only |
| `crates/imperium-core/src/checkpoints.rs` | `internal` (git, through `safe_git`) |
| `crates/imperium-core/src/cloud/mod.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-core/src/eval/throwaway.rs` | no cap: the signature of the backend that refuses every command; nothing starts |
| `crates/imperium-core/src/extension_install.rs` | `command` |
| `crates/imperium-core/src/files/open.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-core/src/lang/launch.rs` | `lsp` (`node` discovery, through `run_capped`) |
| `crates/imperium-core/src/lang/mod.rs` | `lsp` |
| `crates/imperium-core/src/llama_runtime/update.rs` | no cap: a runtime install, check or probe started outside a unit (open, below) |
| `crates/imperium-core/src/local_search/mod.rs` | `search` |
| `crates/imperium-core/src/local_search/port.rs` | `internal` |
| `crates/imperium-core/src/memory_history.rs` | `internal` (git, through `safe_git`) |
| `crates/imperium-core/src/plugin_records.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-core/src/pool/activity.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-core/src/pool/isolation.rs` | no cap: a container runtime's client; the container has its own memory, CPU and pid caps. The image check and the removal are one-shots |
| `crates/imperium-core/src/pool/result.rs` | `internal` (git, through `safe_git`) |
| `crates/imperium-core/src/rpc/caller_key_tests.rs` | no cap: test code only |
| `crates/imperium-core/src/review/publish.rs` | `internal` (git and `gh`, through `safe_git`) |
| `crates/imperium-core/src/safe_git.rs` | `internal` |
| `crates/imperium-core/src/state/workspaces.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-core/src/writers.rs` | `internal` (git, through `safe_git`) |
| `crates/imperium-github/src/git.rs` | `internal` |
| `crates/imperium-github/src/lib.rs` | `internal` |
| `crates/imperium-github/src/secret.rs` | `internal` |
| `crates/imperium-ipc/src/inherited_fds.rs` | the class of the caller's unit: it changes a command before the unit starts it |
| `crates/imperium-ipc/src/keep_awake.rs` | no cap: the system's sleep inhibitor, fixed arguments, killed on drop; a cap must not end it |
| `crates/imperium-ipc/src/landlock_exec.rs` | the class of the caller's unit: it changes a command before the unit starts it |
| `crates/imperium-ipc/src/windows/confine/spawn.rs` | its own job (the confined process of the OS tier) |
| `crates/imperium-local/src/caps.rs` | `model` (the unit), plus uncapped one-shot `docker` and `wsl.exe` probes |
| `crates/imperium-local/src/gpu.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-local/src/gpu_profile.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-local/src/hardware.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-local/src/cursus_runtime.rs` | no cap: a runtime install, check or probe started outside a unit (open, below) |
| `crates/imperium-local/src/process.rs` | `model` |
| `crates/imperium-local/src/process/server.rs` | `model` (the server), plus uncapped `docker` and `wsl.exe` control calls |
| `crates/imperium-local/src/runtime_check.rs` | no cap: a runtime install, check or probe started outside a unit (open, below) |
| `crates/imperium-local/src/searxng_env/runner.rs` | no cap: a runtime install, check or probe started outside a unit (open, below) |
| `crates/imperium-local/src/searxng_env/smoke.rs` | no cap: a runtime install, check or probe started outside a unit (open, below) |
| `crates/imperium-local/src/runtime_shared/elevate.rs` | no cap: a one-shot the user approves at the polkit prompt |
| `crates/imperium-local/src/vllm_env/runner.rs` | no cap: a runtime install, check or probe started outside a unit (open, below) |
| `crates/imperium-local/src/wsl.rs` | no cap: a runtime install, check or probe started outside a unit (open, below) |
| `crates/imperium-mcp/src/servers/spawn.rs` | `mcp` |
| `crates/imperium-pty/src/launch.rs` | `terminal`: adopted, no caps unless reached from outside the desktop gate |
| `crates/imperium-pty/src/supervisor.rs` | `terminal`: adopted, no caps unless reached from outside the desktop gate |
| `crates/imperium-pty/src/terminate.rs` | `terminal`: adopted, no caps unless reached from outside the desktop gate |
| `crates/imperium-sandbox/src/backend.rs` | `command` |
| `crates/imperium-sandbox/src/container.rs` | `command` (the runtime's client; the container has its own caps), plus one-shot probe and removal calls |
| `crates/imperium-sandbox/src/exec.rs` | `command` |
| `crates/imperium-sandbox/src/linux.rs` | `command` |
| `crates/imperium-sandbox/src/macos.rs` | `command` |
| `crates/imperium-sandbox/src/windows.rs` | `command` |
| `crates/imperium-script-worker/src/bin/confinement_probe.rs` | no cap: test code only |
| `crates/imperium-script-worker/src/bin/windows_probe.rs` | no cap: test code only |
| `crates/imperium-script/src/process.rs` | its own unit: the script worker's |
| `crates/imperium-script/src/windows/launch.rs` | its own job: the script worker's |
| `crates/imperium-tools/src/caps.rs` | `command` |
| `crates/imperium-tools/src/cas.rs` | `cas`: the calculator, in a unit through `run_capped` |
| `crates/imperium-tools/src/caps/groups.rs` | no cap: the daemon's one-shot container runtime calls (info, stats, removal) |
| `crates/imperium-tools/src/confine/linux.rs` | `command` |
| `crates/imperium-tools/src/confine/macos.rs` | `command` |
| `crates/imperium-tools/src/confine/mod.rs` | `command` |
| `crates/imperium-tools/src/exec.rs` | `command` or `hook`, by the caller |
| `crates/imperium-tools/src/internal.rs` | `internal` or the class the caller names |
| `crates/imperium-tools/src/os_probe.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-tools/src/processes.rs` | `command` |
| `crates/imperium-tools/src/runtime.rs` | `command` |
| `crates/imperium-tools/src/sandbox.rs` | `command` |
| `crates/imperium-tools/src/sandbox_landlock.rs` | `command` |
| `crates/imperium-web/src/download.rs` | no cap: an opener or a one-shot probe with no tree to cap |
| `crates/imperium-web/src/launch.rs` | `browser` |
| `crates/imperium-workflow/src/update/fetch.rs` | no cap: a git fetch of a pack source that only the user asks for (`imperium pack check`, or the daemon's user-only `packs.check`), with fixed guards and a 5 minute timeout; not agent-driven |

The tamper tests, which hold that an agent, a project or a lower layer cannot raise or escape a cap:

- `imperium-policy`, `floor.rs`: `changing_trusted_projects_is_refused_in_every_mode` (covers
  `config set limits.mode`) and `escalation_changes_ask_every_time_in_every_mode_and_are_never_sticky`.
- `imperium-config`: `a_source_that_may_only_narrow_cannot_raise_or_weaken`,
  `a_raise_is_named_and_a_lowering_is_not`, `environment_variables_can_only_lower_a_cap`,
  `the_user_s_own_file_and_set_can_raise_a_cap_and_a_floor_holds`,
  `an_environment_variable_may_only_lower_the_memory_the_caps_are_a_share_of`,
  `a_project_can_only_lower_the_caps`,
  `lower_trust_config_layers_cannot_supply_inline_server_caps`.
- `imperium-core`: `on_a_server_the_caps_are_the_token_holders_to_change`,
  `an_unreadable_journal_is_kept_as_a_backup_and_never_overwritten_blind`,
  `a_cgroup_root_is_honoured_only_by_a_daemon_that_was_not_started_on_demand`,
  `a_terminal_that_cannot_be_capped_is_refused_outside_the_gate`.
- `imperium-limits`: `an_os_tier_command_cannot_write_its_units_cgroup_files`,
  `breakaway_cannot_leave_a_unit`, `a_units_child_cannot_break_away_from_the_agent_job`,
  `an_uncapped_commands_child_cannot_break_away_from_the_agent_job`.

## SSH hosts

**Implemented (phase 7):** `imperium remote connect <destination>` (a `user@host` or a `Host`
from `~/.ssh/config`) runs `imperium daemon endpoint` on the host over SSH (`BatchMode`, so
keys come from the SSH agent and no password is ever asked for or stored), starting the
host's daemon with `imperium daemon start` if it is not running, then forwards a free local
port to the remote daemon's loopback port (`ssh -N -L`, with `ExitOnForwardFailure` and
keep-alives) until Ctrl+C. The forwarded endpoint, with the remote daemon's per-launch token,
is recorded in `<data>/remotes/<name>.json` (readable only by the user on Unix) and removed on
disconnect. A name (`--name`, `--remote`, or the destination with every other character made
`_`) is up to 64 ASCII letters, digits, `.`, `-` and `_`, starting with a letter or digit, with
no `..`, no trailing `.` and no Windows device name; any other is refused before a path is made; `imperium --remote <name> <command>` talks to the remote daemon, which owns the
host's files, processes, models, and GPUs (its own `models.folders`, runtimes, and isolation
apply). With `daemon.socket` on at the host (Unix hosts), `imperium remote connect
<destination> --socket` forwards the host's Unix socket to a local socket instead of a TCP
port (`ssh -N -L <local>.sock:<remote>/ipc/daemon.sock`, the local end mode 0600), and the
recorded endpoint then has no URL, only that socket
([02](02-architecture.md#protocol)). For a server in a container, `--server-dir <host folder>` (with `--socket`) reads the folder's `endpoint.json` with `cat` and forwards its `daemon.sock`, without `imperium` on the host or anything started there. Not yet: installing `imperium-core` on the host,
`~/.ssh/config` discovery in the app, choosing a remote in the desktop app (its connection form accepts the
recorded URL and token), and cross-host routing. The calls the daemon answers only to a process of the user's own on its local socket (pairing a phone, the OpenAI-compatible API and its token, connectors, plugin secrets, runtime downloads, the terminal settings) are refused over `imperium --remote` and any other SSH-forwarded connection, and from the app's own Terminal pane (its shell carries the spawn mark): they need a local session on the host itself.

<a id="tls-remotes"></a>**TLS remotes (implemented, server package stage 6):** a server's remote TLS
listener ([02](02-architecture.md#remote-tls-listener)) is reached directly, without SSH:

- `imperium remote add <name> wss://<host>:<port> [--pin sha256/<base64>]` records the listener
  in `<data>/remotes/<name>.json` (address and pin only, with `/rpc` added to a bare address) and
  reads the server's remote token from standard input, or prompts for it without echo at a
  terminal. The token is never an argument, so it is not in the process list. It is stored as the
  secret `remote.<name>.token` in this machine's secret store (not at all where secrets are a
  read-only folder of Docker secrets: the command is refused first, naming the secret). A name is
  lower case letters, digits, `-` and `_`; an address is `wss://` only (no plain-text remote),
  with no user name, query or fragment; an existing remote is not replaced (`remove` it first).
  `imperium remote list` shows each remote's name, kind, address and what is trusted, never a
  token; `imperium remote remove <name>` forgets a TLS remote and its token.
- `imperium --remote <name> ...` reads the record, then the token from the secret store, and
  connects to the listener with TLS 1.3 and `Authorization: Bearer <token>` on the upgrade. The
  pin is what `imperium server info` prints on the server (the SHA-256 of the certificate's
  SubjectPublicKeyInfo). **With a pin, the server is trusted only if its key matches** (chain,
  host name and dates are not consulted, and the handshake must be signed by that key); a
  self-signed listener, which is what the daemon makes by default, needs one. **Without a pin**
  the platform's certificate verifier decides, host name included, for an operator certificate
  from a public CA. There is no trust on first use: a pin is never learned or updated from what
  the server shows. A key that changed (the generated key file was deleted) fails as a mismatch
  until the remote is added again with the new pin.
- Failure never weakens the connection. A server that fails the pin or the platform check is an
  error before any request is sent (the token is only sent after the handshake is verified),
  and is not retried differently; there is no plain-text, unpinned or unauthenticated fallback.
  The client also refuses to send a token in the clear to a `ws://` address that is not on this
  machine, and a `wss://` remote with no stored token is an error rather than an unauthenticated
  request. Errors and the record name the secret, never its value. A connection attempt gives up
  after 20 s.
- The listener serves what the local socket does not: the calls only the local socket may make
  stay refused over TLS ([02](02-architecture.md#remote-tls-listener)). The desktop app's
  forwarder for a TLS server is separate work (server package stage 10).

- Hosts are configured from `~/.ssh/config` entries or added manually; keys stay in the user's
  SSH agent. Imperium never stores SSH passwords.
- On first connect, Imperium installs or updates a matching `imperium-core` on the host (with
  consent), starts it bound to a Unix socket, and forwards that socket.
- The remote daemon owns the remote files, processes, models, and GPUs. The local router can
  still send remote subagents to hosted endpoints or to local-machine models when the user
  allows cross-host routing.
- Model folders, runtimes, and isolation tiers on a host are configured on that host.

## move_file

`move_file(source, destination, overwrite=false)` moves or renames a file or folder.

- It is judged as reading and editing `source` and as writing `destination`, so rules for
  `read_file` hold for the source and rules written as `Edit` hold for both, as do deny and ask
  rules that name `move_file`. One approval shows both paths. It asks in `auto` mode wherever a
  write would ask, and no rule is saved from that approval. Plan mode refuses it.
- A folder is not moved when anything in it is refused or asks under the rules or the safety floor,
  or when it holds more than 20,000 entries.
- Links are moved as links and never followed. The destination must not exist unless `overwrite`
  is true, and a folder is never replaced. A rename that changes only letter case works.
- Across volumes it copies, compares and only then removes the source; a failed copy is removed
  and the source stays.
- It is not offered to external harnesses through the tool bridge.

## move_text

`move_text(source, first_line, last_line, target, anchor_line, position, copy=false)` moves or
copies whole lines before or after an anchor line, in the same file or another. Each line is
named by its exact full text and must be unique in its file; the model never sends the block.

- The bytes that arrive are the source's. The only byte ever added is one line terminator in the
  target's style, where the block or the anchor line has none.
- The agent must have read or written both files, unchanged since; after a resume it reads them
  again. A missing or repeated line, an anchor inside the block or a file that is not UTF-8
  refuses the call and changes nothing. Both files are locked, and a failed second write restores
  the first.
- It is judged as `edit_file` on the target and `read_file` on the source, plus `edit_file` on the
  source when moving; rules that name `move_text` hold too. Plan mode refuses it.
- The answer shows both paths, the line count and the lines around both places (not to an agent
  that may not read the files). Imports, indentation and references are not changed.
- It works through a remote runtime, and is not a core tool, so tool loading defers it.

### What the agent's input may not do (implemented)

## The `lookup` confinement profile

A second fixed profile beside the CAS one, for the reference lookup server. It runs one program,
the daemon's own binary, which may read itself and the packs folder. It starts no other process
and has no network, no home folder and none of the launcher's environment. Where the sandbox
cannot be built the launch is refused with the reason; nothing runs unconfined.

- Linux: bubblewrap as for CAS, plus a seccomp filter refusing `fork`, `vfork` and every `clone`
  that does not make a thread (`clone3` answers `ENOSYS`).
- macOS: the Seatbelt profile without `process-fork`, allowing `process-exec` of that binary only.
- Windows: `imperium-core confine --profile lookup` runs it in the AppContainer
  `Imperium.Lookup` with the inherited standard streams, no broker and no workers, in a job
  limited to one process.

## Lookup pack store

The offline reference packs live on the daemon's computer in `<data>/lookup/packs/<pack>/<version>/`, each with its licence file. The lock file `packs/lookup.lock` is compiled into the daemon and is the only source of addresses, sizes and hashes. `lookup.install` and `lookup.remove` are the user's own calls (CLI: `imperium lookup`); the daemon fetches nothing by itself, and a headless run only with `--fetch-lookup-packs`.

A download is HTTPS only, to the lock's host or a listed redirect host, capped at the pinned size, resumed with a range request after an interruption, and moved into place only when pack and licence have their pinned SHA-256. Pending entries and share-alike entries without `licence_cleared` are not installable. A non-core pack needs its licence accepted. A removed core pack is not fetched again unless named. The packs may use 1500 MB.

The daemon records each pack's hash, size, modification time and last full hash in `<data>/lookup/state.json`; the reference server is told to check the hash when size or time differ, after an update and after seven days.

### The built-in reference server

`imperium_lookup` is not an `[mcp.servers]` entry. With `mcp.builtin.lookup.enabled` (off by default) the daemon adds it to a session's servers: its own program, under the lookup confinement and in a `lookup` cap unit. If no pack is installed, or confinement or a cap unit is unavailable, the session starts without it and one notice says why. Only installed core packs are served. The daemon hashes a pack itself when its size or time changed, after an update and after seven days, and leaves a changed one out. `mcp.list` shows it as built in with its state. The name is refused from user, environment and project configuration and from plugins.

## Pool sessions on the computer that takes them

A paired computer may start a read-only task here (`pool.session_start`). The snapshot is checked
out into a run folder of its own and a model loop runs on this computer's local models with three
tools: `read_file`, `list_files` and `run_command`. It is not a daemon session, so none of this
computer's settings, permission rules, hooks, MCP servers or plugins, and none of the project's
own configuration, is loaded. Writers, secrets and resumed conversations are refused.

- Commands run in the throwaway sandbox on Linux and in a container on Windows and macOS (the
  `isolation.container_image` must already be there; nothing is pulled), with no network. The OS
  tier is never used. Without either, the task is refused with the reason; `pool.infer` still works.
- Every command is asked of the computer that sent the task; its answer names the call by the
  SHA-256 of `{tool, arguments}`.
- File tools resolve links first and refuse anything outside the folder.
- Without a heartbeat for `pool.worker.lease_s`, nothing starts, a running command is stopped and
  a waiting request is withdrawn. Sending the start again with the same epoch re-attaches. After
  `pool.worker.orphan_s` the task and its folders are deleted.
- The sandbox still shows the system folders (`/usr`, `/etc`) read-only; it shows nothing of the
  user's home, the daemon's data or the snapshot cache.

### A lost pool worker

A subagent sent to a worker keeps, with its record, the computer, the task's epoch and the lease
the worker reported. Its checkpoint is the brief and the calls the worker reported. When the worker
is lost the subagent is interrupted and can be resumed on this computer, on a local model, once the
worker's lease plus 10 s have passed since the last frame (after a restart, since the pool was
first used). The old worker is told to forget the task when next connected, and its late frames are
dropped. Cancelling it sends the worker `pool.session_cancel` and `pool.forget` then. With
`pool.dispatch.auto` on it resumes by itself after the wait. A writer works in a worktree at the
work imported from that worker (`refs/pool/<task>/result`), and is not resumed without it. A record
with none of these fields is a local subagent.

A worker counts its lease by the monotonic and the wall clock, whichever has run further, so a
computer that slept starts no tool call. It accepts the conversation of a task resumed from another
worker (never a system message), and `pool.forget` ends the one task it names.

Not built: resuming on another worker, and sending a writer to one. A model call cut while it
streams is retried once on this computer's model; the fragments already shown are not withdrawn.
Messages still owed to a worker are kept in memory only.

## Sending a read-only subagent to a pool worker

`spawn_agent` with `run_there` (and a worker named by `machine`, or automatic placement) runs the
whole subagent there. Writers, single calls, harness, knowledge, critic and report-schema
subagents are refused.

- The first time a project goes to a worker, only the user is asked, with the paths sent and left
  out; no rule, mode or agent answers. The yes is remembered for that project and worker.
- Each request is judged on its own arguments: a path that is outside the project or was left
  out is denied, then this computer's deny rules apply, plan mode refuses commands, an allow rule
  runs the call, and otherwise the user is asked.
- Answers are signed with `imperium.pool.sign` (Ed25519), made on first use. The public key goes
  over the paired channel before each task, so computers paired earlier need no new pairing. The
  worker refuses an answer not signed for this call, task, epoch and its own key.
- The report is the subagent's result. A lost worker leaves it interrupted (see above).

Before an input is approved, and again before it runs, the element it lands on (by ref, by point
or the focused one) is read from the page.

- Nothing is typed, set or pasted into a password, one-time code, card, CVC, IBAN or SSN field;
  the refusal points to `browser_handoff`.
- Clicks, typing and keys in a reCAPTCHA, hCaptcha, Turnstile or Arkose frame or challenge page
  are refused.
- A consequential step (buy, pay, order, checkout, subscribe, send, post, publish, delete,
  remove, confirm, transfer, accept, agree, sign up, create account; or submitting a form that
  holds a credential or payment field) asks every time, also on an always-allowed site, under
  allow rules and in full mode, and is refused in an unattended run. So does an input into a
  frame that cannot be read. If the element changes after the approval, the call is refused.

The words are English only. A batch in a session without site grants is approved as a whole. A
page script that moves the focus while text is being typed is not caught.

### Handing the browser to the user (implemented)

`browser_handoff` (`reason`, `timeout` 30 to 1800 seconds, default 600) asks, gives the browser to
the user and waits for *Give back* without holding the browser. On timeout or cancel, control
returns to the agent unless the user had started using the browser. It is refused inside
`browser_batch` and in unattended runs. `web.headless` is still read but ignored: the browser is
always headless.

### Screencast of a tab (daemon side only)

`Browser::screencast` streams the active tab (`Page.startScreencast`: JPEG quality 60, at most
1280x900, about ten frames a second) until it is dropped. Only the newest frame is held and a
frame is acknowledged when it is read, so a slow reader drops frames instead of queueing them.
No protocol method or event carries the frames yet, so nothing calls it and nothing streams.

### Browser cookies, sign-ins and unattended turns (implemented)

`browser.cookies` is `shared` (the default: one signed-in profile for your sessions),
`per_session` (a profile per session, deleted with the session) or `off` (a context in memory).
It is read only from your own `config.toml`: a project file or environment variable cannot change
it, and agents cannot set it. A change applies from a session's next browser start.

Background and pre-approved sessions always run `off`. In a turn nobody typed (a review, a
report, a capped turn) every browser tool on a `shared` or `per_session` context, or on one you
signed in to, is refused,
for the session's subagents too; your next typed turn has it back.

You can take one session off the saved cookies (`browser.cookies_opt_out`). The opt-out closes
its tabs, is kept in the session record across restarts and resumes, cannot be undone, and always
wins. `browser.clear_data` deletes the shared profile, or with a session id that session's own.
Both are your calls alone (desktop app). The Browser panel lists the domains that have a cookie,
never a value.

File tools refuse the profile folders under `<data>/browser` in every mode. On the `os` tier a
command cannot read them either; on the `policy` tier a command can still reach a profile past
the floor's best-effort ask.

The marker for shared sign-ins is carried on the answers to the user's own browser calls; the
`browser_view` event does not carry it.

### Browser diagnostics (implemented)

`[browser] diagnostics` (off by default, read only from the user's own config) adds three tools
to sessions started afterwards. `browser_console` and `browser_network` list the newest 500
console messages and requests of the session's own tabs, 2,000 characters an entry, kept only
while a tab is the active one. A request is its method, URL and status: user info, the fragment
and every query value are redacted, and headers and bodies are never kept. Console text also
goes through the daemon's secret redaction. All output comes in the page-content frame.

`browser_eval` runs a script in the active tab (10 seconds, 20,000 characters of result). Every
call asks, in `full` mode too, shows the whole script, and cannot be put in a batch. It exists
only in an `off` context: not with shared or per-session cookies, not after a takeover or a
cookie import, and not once a page read or scripted in this browser held a password, code, card
or token field. A script that leaves the tab on another site without a grant has the tab blanked
and its result withheld. That check is after the fact: the navigation request itself has already
been sent, so read the script before approving it.
