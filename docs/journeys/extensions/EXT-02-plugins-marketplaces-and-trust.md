# EXT-02: Plugins: marketplaces, browse, install, approve (trust view), update, secrets, uninstall

The title bar has separate Installed skills, Installed plugins and Installed mods controls, plus Extensions for the full Connectors and Plugins window. Installed plugins opens the Plugins view directly on Installed. The full Extensions window has Connectors, Plugins, Skills, Marketplaces and Trust tabs. Opened from Settings it sits over it, and closing returns there with focus on the button.

Persona: user extending Imperium with plugins; cautious about what runs.
Goal: add a marketplace, browse and install a plugin, review exactly what it will run before approving, supply its secrets, update and uninstall it.
Entry state: no plugins; the built-in marketplace present; a local or GitHub marketplace source to add (use a test marketplace fixture; never approve an unknown plugin in a recorded walk).
Preconditions: F-DEV; desktop dev build (plugin approval uses a native confirmation).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open installed Plugins directly | Titlebar button "Installed plugins" | Modal "Installed plugins" opens directly on Plugins -> Installed with search box "Search plugins". Disabled plugins remain listed with "Off" and their approval state remains visible; the skills awaiting approval remain a separate named section. Close or press Escape to return focus to "Installed plugins". |
| 1a | Open full Extensions | Titlebar button "Extensions" (or Settings -> Connectors -> "Open Extensions") | Window "Extensions" with tabs Connectors, Plugins, Skills, Marketplaces and Trust. Plugins opens with tabs "Installed", "Browse", "Marketplaces" (aria "Plugin views") and search box (aria "Search plugins"). |
| 2 | Marketplaces | Tab "Marketplaces" | Section "Add a marketplace": field "Source", field "Revision", Add; list "Marketplaces" with "Built in" badges, per-row "Refresh <name>", "Turn off"/"Remove <name>" (built-ins turn off: "Turned off. Turn on adds this source again." with "Turn on"); empty "No marketplaces - Add one above to browse the plugins it lists." |
| 3 | Add one | Source `owner/repo` or path, Add | Row appears; Browse lists its plugins |
| 4 | Browse | Tab "Browse" | "Reading the marketplaces..." then cards filtered by "Marketplaces" and "Categories" lists; each card lists Skills, Commands, Agents, MCP servers counts; badges "Installed", "Update available" (title "The marketplace has changed since this was installed"); messages "The marketplace does not say what this plugin contains." / "This version cannot read this plugin's source, so it cannot be installed." |
| 5 | Install | Install on a card | Trust view opens: "Reading what this plugin runs..." then a list of hooks, MCP servers, Ratio harnesses (run with the plugin's trust) with "Starts a launcher" warnings, "Claims by the plugin, not verified", skills, commands, agents; title "Approving lets this plugin run what is listed below"; or "This plugin has no hooks, servers or harnesses, so there is nothing to approve. It adds only skills, commands or agents." |
| 6 | Approve | Approve (native confirm) | OS-level confirmation (Windows: "Waiting for your operating system's confirmation..."); installed and enabled; Installed tab lists it. "Installing without approving leaves the plugin withheld: it does not load until it is approved." |
| 7 | Secrets | Installed -> plugin shows "Needs secrets": form "Secrets for <plugin>" with "Value for <VAR>", Save, "Delete saved"; badges Saved/Missing | Values are never shown again after saving |
| 8 | Turn on/off | In Installed, keyboard-focus a plugin switch and press Space (or use pointer) | The switch and plugin state update; "Off" clears when enabled. A withheld plugin keeps its separate approval state and does not load until approved. |
| 9 | Update | "Check <plugin> for an update" | "Already up to date. There is nothing to update." or "Review the update": trust view with "What this update changes in what runs" (Added or changed, Removed or replaced, or "Hooks and servers are unchanged / Nothing else changed either." variants) |
| 10 | Folder plugin | A plugin folder not from a marketplace | Text "This folder did not come from a marketplace. Approve lists exactly what it would run, from the folder as it is now." |
| 11 | Agent-installed skills | Section "Skills waiting for approval" | "An agent installed these. No session lists or loads a skill until you approve it." |
| 12 | Project suggestions | A project with `.claude/settings.json` marketplaces | Tab/view "Suggestions": "The project's files suggest these. Nothing is added or installed until you do it." with Review, Find, "Dismiss marketplace <source>", "Dismiss plugin <id>"; "Suggestions from this project are turned off." when `plugins` suggestions off |
| 13 | Uninstall | "Uninstall <plugin>" -> confirm "Uninstall"/"Cancel" | Removed; undo toast "Undo" within the window; secrets removed on request |

Success criteria

- Approved plugins load in new sessions only; the trust list matches the files; withheld plugins never load; uninstall removes files and (optionally) secrets.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 3 | Source unreachable / not a marketplace | Error in the form; row not added |
| 5 | Plugin changed since the marketplace listing | Warning that the installed copy differs ("Approval is for what the marketplace offers now. Update first, then approve what that update brings.") |
| 6 | OS confirmation refused | Plugin stays withheld |
| 6 | Server mode | "Approval is not available here" title; plugin approvals refused |
| 9 | Plugin cannot be compared | "What changed could not be worked out" / "The installed version could not be read for a comparison, so read the whole list below as new." |
| any | Not connected | "Not connected - Connect to imperium-core to manage plugins." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Enter/Space opens; Escape closes; titlebar action is not a drag target | Dialog named "Installed plugins"; inner "Plugin views" tablist and "Search plugins" are named | Off and approval are text labels, not colour alone | focus enters dialog and returns to the opener |
| 5 | Trust view: long lists navigable; headings for Hooks, MCP servers, etc. | headings read | warning notices 4.5:1 | focus into the view; Cancel returns |
| 13 | Confirm buttons labelled | read | danger 4.5:1 | initial focus Cancel (verify) |

Variants

- 400px: titlebar controls wrap with no horizontal overflow and remain reachable; 560px; light/dark; Interface scale 200% (trust lists must not clip).

What changed

- 2027-01-01 INSTALLED-MODALS adds a separate titlebar control that opens Plugins directly on Installed; disabled entries and approval state stay visible, and closing returns focus to the control. The hosted installed-modals spec checks keyboard toggling of a disabled approved plugin.
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.

## Team lock list

A plugin or skill accepted from the team's lock list shows "Installed by team sync `<name>` from
`<source>`" and stays withheld until approved like any other download. Undoing the install removes
it.
