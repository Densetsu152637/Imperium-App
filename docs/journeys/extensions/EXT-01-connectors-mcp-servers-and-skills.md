# EXT-01: Connectors: add, test, sign in to and remove MCP servers; skills; trusted projects

The title bar has separate Installed skills, Installed plugins and Installed mods controls, plus Extensions for the full Connectors and Plugins window. Installed skills opens the ordinary `mcp.list` Skills inventory directly. The full Extensions window has Connectors, Plugins, Skills, Marketplaces and Trust tabs. Opened from Settings it sits over it, and closing returns there with focus on the button.

Persona: user adding GitHub, a database or web search tools for agents.
Goal: browse the directory, add a connector with secrets, add a custom server (command or URL), test it, sign in where needed, disable and remove it, and manage skills and trusted project folders.
Entry state: no connectors; F-DEV; a local MCP server command available (for example `npx -y @modelcontextprotocol/server-filesystem <dir>`) or the fake daemon `fakeConnectors`.
Preconditions: network for directory loading; for sign-in a remote OAuth server (skip and record when absent).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open installed Skills directly | Titlebar button "Installed skills" | Modal "Installed skills" opens directly on the Skills inventory with search box "Search skills" and no connector, plugin or approval-queue tabs. User and plugin-origin skills remain labelled by origin; withheld state and its reason stay visible. With no skills, show "No skills." and the config-folder guidance. Close or press Escape to return focus to "Installed skills". |
| 1a | Open full Extensions | Titlebar button "Extensions" (or Settings -> Connectors -> "Open Extensions") | Window "Extensions" with tabs Connectors, Plugins, Skills, Marketplaces and Trust. Connectors opens with tabs "Installed", "Browse", "Agents" (aria "Connector views"), search box (aria "Search connectors"); Installed shows "MCP servers" with empty state "No MCP servers yet - Connectors give agents tools such as GitHub, a database, or a browser." and button "Browse connectors". |
| 2 | Browse | Tab "Browse" | "Loading the directory..." then cards by category (list "Categories", with "All"); each has "Add <name>" (aria) and "Learn more"; installed ones show "Added" (title "Already installed"); search with no hit: "Try another word, or pick All." |
| 3 | Add one | "Add <name>" | Form "Add <name>": field "Name" and the variables it needs (secret values go to the keychain); buttons Add and Cancel |
| 4 | Custom server | "Custom connector - Any MCP server: Add a server by the command that starts it or the URL it serves on." | Form: "Name" (my-server), "Type" (Local command: "A process speaking MCP on stdin/stdout"; Remote URL: "A streamable-HTTP MCP endpoint"); for command: "Command" (npx), "Arguments" (one per line, e.g. -y / @scope/server), "Environment" (KEY=value lines), "Secret variables" (rows: "Variable name" API_TOKEN, "Value of <name>", "Remove <name>"); for URL: "URL" (<https://example.com/mcp>), "Bearer token", "Headers", and "Sign-in client" for a server with no automatic registration ("Client ID", "Client secret" shown only as "Not set" or "Set · type to replace", "Callback port"); both: "Tools that run without asking", "Timeout (seconds)" |
| 5 | Test | Row menu "More for <server>" -> "Test connection" | A notice reports the connection test result. The refreshed row shows its current status and tools, error, or Sign in action. |
| 6 | Sign in | Menu -> "Sign in" | "Finish signing in in your browser. If it did not open, use this address:" with "Open again", "Copy address", "Cancel"; on success the status updates |
| 6a | Grant more access | After a tool call the server refused for too little scope, reopen Installed | Badge "Needs more access", a notice naming the missing access, and "Sign in again"; the server stays signed in and nothing opens until it is pressed |
| 7 | Toggle | Switch "<server> enabled" | Off: badge "Off"; agents lose its tools in new sessions ("New sessions use these servers; running sessions keep the ones they started with.") |
| 8 | Configure and remove | Menu -> "Configure" / "Remove" (confirm "Remove <server>") | Edit reopens the form. Switching a capped local command to Remote URL shows that saving removes the process limits. Remove deletes the connector and its secrets. |
| 8a | Check a capped connector | In the native desktop connected to this machine, reopen Installed after a stdio cap stop | The connector shows Error with “failed: memory limit”. A successful manual test adds a separate result and the row retains the runtime error. Ordinary browser and remote-daemon inventories use their public status. |
| 9 | Plugins and skills lists | Same Installed tab: sections "Plugins" ("Needs approval", enabled switch "<plugin> enabled") and "Skills" (SKILL.md files in the config folder's skills; "Withheld" until approved) and "Problems" | Items listed; hide button "Hide" for a notice |
| 10 | Agents tab | Tab "Agents" | Agent files view (EXT-04) |
| 11 | Trusted projects and extensions settings | Settings -> Connectors rows below the buttons | Rows from the table below |
| 12 | Reference lookup (built in) | Installed tab, section "Reference lookup (built in)" | Badge and switch "Reference lookup enabled" (`mcp.builtin.lookup.enabled`), and each pack with version, state, size, licence and attribution. With no pack installed: "Reference packs are not installed." and "Install"; an optional pack first asks to accept its licence, showing address, size, digest and licence. No edit, remove or test of the server. On a server the packs are managed there |

Settings in this journey

| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `mcp.trusted_projects` | Trusted MCP projects | list, one per line | Project folders whose .mcp.json servers may start. | user only |
| `extensions.plugin_dirs` | Plugin folders | list, one per line | More plugin folders (Claude Code layout), besides <config>/plugins. | user only |
| `extensions.disabled_plugins` | Disabled plugins | list, one per line | Plugins, by name, whose skills, commands, hooks, and servers are not loaded. | user only |
| `extensions.lazy` | Load extensions on use | toggle | Agents start with each skill's and plugin's name and description, and load the rest on first use. Off loads every skill's instructions and starts every plugin's servers up front. | user only |
| `extensions.eager` | Always-loaded extensions | list, one per line | Skills and plugins, by name, loaded up front even when extensions load on use. | user only |

Success criteria

- Server persists after restart in `mcp.servers.<name>`; secrets are in the keychain, absent from config and UI; a new session lists the server's tools; removing it removes them.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Installed inventory unavailable | A visible error notice names the failed read; the dialog remains open so it can be closed or retried by reopening |
| 2 | Directory unreachable | Notice; Custom connector still works |
| 3 | Missing required variable | Add disabled or inline error |
| 4 | Bad command (not found) | Test shows the spawn error; nothing runs at add time |
| 4 | Header or env line without separator | Line ignored or error (record) |
| 5 | Timeout | "Error" with timeout text; adjust "Timeout (seconds)" |
| 6 | Browser blocked | Use "Copy address" |
| 8 | Server in use by a running session | Removal applies to new sessions; note shown |
| 1 | Server mode (`daemon.server`) | Connectors and agent files are shown without the buttons that change them, and a notice says why and where to change them |
| any | The window switches to another daemon while an action runs | The late result changes nothing there and starts no connection test |
| any | Not connected | Empty state "Not connected - Connect to imperium-core to manage connectors." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Enter/Space opens; Escape closes; titlebar action is not a drag target | Dialog named "Installed skills"; search named "Search skills" | origin and withheld labels carry meaning without colour | focus enters dialog and returns to the opener |
| 1a | Extension tabs are a tablist with arrow keys | "Extension views" tablist | selected tab not colour only | tab content first control; closing returns to Extensions opener |
| 4 | Radios/fields labelled; list rows removable by buttons "Remove <name>" | read | n/a | after Remove focus moves to a neighbour |
| 7 | Switch named "<server> enabled" | state read | n/a | stays |

Variants

- Window at 400px: all titlebar controls wrap without horizontal overflow; Installed skills stays reachable by keyboard and pointer. At 560px extension tabs stay reachable; light/dark; Interface scale 150%.

What changed

- 2027-01-01 INSTALLED-MODALS adds a separate titlebar control for Installed skills. It opens the ordinary installed skills inventory; agent approval requests remain under Plugins, Installed. Keyboard close returns focus to the titlebar control. J12c covers the empty state; installed-modals.spec.ts covers populated and unavailable states.
- 2026-12-28 FU-d/31 adds the sign-in client fields to step 4 and step 6a for a sign-in that is too narrow.
- 2026-12-27 69/L5c adds the built-in reference lookup entry, step 12.
- 2026-12-27 #886 a server refuses connector and agent file changes from every connection, so they are shown without their buttons.
- 2026-12-27 68/4b records that a late result cannot reach another daemon.
- 2026-12-26 68/4b keeps manual test results separate from runtime errors in steps 5 and 8a.
- 2026-12-26 68/4b adds the local runtime error to Installed and a deliberate cap clear when switching a local command to Remote URL.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
