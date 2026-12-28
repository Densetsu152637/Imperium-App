# 16 — Pets

Pets are animated pixel companions that act out what the agents are doing. Imperium uses
the Pixel Pets v3 format from [Imperium Nursery](https://github.com/Densetsu152637/Imperium-Nursery) as its native pet
format and implements its behaviour engine in the Rust runtime, so every client — desktop,
CLI/TUI, and phone — shows the same pet in the same state.

**Implemented (phase 9, `imperium-pets` and the daemon's pet engine):** Pixel Pets v3
packages load and are checked as the format requires (`spriteVersionNumber` 3, `id` equal to
the folder, cell sizes 16–128, strips present at frames × cell size and at most 96 KiB, `idle`
drawn, overrides and custom animations on rows 22+), with fallback chains for animations a
pet does not draw. The arbiter implements the format's rules (loops per source, priorities,
one-shots interrupting only equal or lower priority, 1500 ms coalescing, `minMs`, P5
transitions, `waking` before reacting while asleep, `duck-in`/`pop-out` hiding, `alert`,
sleeping after `pets.sleep_after_minutes`, and fidgets) with injected time. One pet per daemon
is fed by every session's and subagent's status events (never transcript text) and sends
`pet.state` to every client with the start time, so all clients that draw it draw in phase.
`imperium pet` draws it in a terminal, and the [Nursery](#imperium-nursery) mod is the desktop's
pet panel; the phone app does not draw it yet. `pet.state` and `pet.list` carry the daemon's clock
(`now_unix_ms`): a client takes the difference to its own clock when the message arrives and draws
by the daemon's. Without the field, from an older daemon, the animation starts at receipt.
Requests from unattended work are sources of their own (`approval:<id>`) and hold the pet in
`waiting` until they are answered or withdrawn. A request that stands for a session's call is
counted once, as that session's. A scheduled run (`schedule:<id>`) holds the pet in `working`
until it ends. `pet.interact` pats it. `pet.list` and `pet.strip` serve
the metadata (with each pet's drawn animations and raw `pet.json`) and strips; both work with
`pets.enabled` off (`pet.list` then has no `selected` or `state`, and `pet.strip` takes a
`pet_id`, defaulting to the selected pet). Pets are found in `pets.folders`, `<config>/pets`, `~/.claude/pets`,
and a `pets/` folder next to the daemon; Pixel Clawd ships in the repository's `pets/` with the
Pixel Pets licence and notice. With `pets.behaviours` on, the selected pet's own WebAssembly
behaviour runs in the daemon ([below](#behaviours-of-pet-packages-implemented)).
Not yet: the `look` glance, the `imperium` bindings, scopes other than global, the floating overlay, `pet.install`/
`pet.select`, and the Codex importer.

## Compatibility

- **Native format: Pixel Pets v3** (`spriteVersionNumber: 3`): a folder with `pet.json`, an
  8 × 22 atlas (`spritesheet.png`), and per-animation `strips/`. The format document in the
  Pixel Pets repository (`docs/pet-format-v3.md`) is normative; Imperium follows its package
  layout, atlas, pixel-art rules, 22 animations, fallbacks, and P0–P6 priorities.
- **Codex pets** (`hatch-pet` v1/v2) import through the Pixel Pets importer; rows 0–10 keep
  their meaning, so they work without redrawing.
- **Existing pet folders** (`~/.claude/pets`, `CLAUDE_PETS_DIR`) can be added as extra pet
  folders, so pets made for the Claude Code plugin work unchanged.
- Pixel Pets is MIT-licensed; bundled pets and tools ship with its `LICENSE` and `NOTICE`. Each
  pet keeps its own licence from `pet.json`.

## Engine (`imperium-pets`)

The Pixel Pets **arbiter** is implemented in Rust inside the daemon, which removes the v3
plugin's current limits:

| Pixel Pets v3 plugin limit                 | In Imperium                                                     |
| ------------------------------------------ | --------------------------------------------------------------- |
| One chat; sources are the main turn and its subagents | Sources are every session, subagent, project agent, and schedule across all projects |
| Pet lives in a pane inside one window      | Pane, panel module, **and** an optional floating always-on-top overlay that can pop out of the window |
| Permission prompts inferred from tool verdicts | Exact events from the daemon (`approval.requested`, `approval.resolved`) |
| "Denied" recognised from error wording     | Typed permission-decision events                                |
| Terminal shows a text line                 | TUI crops frames itself (Kitty/Sixel graphics, or half-block truecolour) |

Arbiter rules are as in the format: loops are states and one-shots are reactions; one-shots
interrupt only equal or lower priority; one-shots within 1500 ms coalesce; `minMs` prevents
flicker; `waking` plays first after `sleeping`; a `look` glance toward a new source; hidden
after `duck-in` until `pop-out`. **Pets never call a model.**

## Event mapping

| Imperium event                                   | Animation                                        |
| ------------------------------------------------ | ------------------------------------------------ |
| Session opened / daemon starts                   | `pop-out`, then `waving`                         |
| Agent turn running / ends cleanly / errors       | `working` loop / `jumping` / `failed`            |
| `spawn_agent`                                    | `summoning`, then that source's `working` (`review` for reviewer roles) |
| Subagent completes / fails                       | `jumping` / `failed`, with a glance toward it    |
| Approval requested (any source)                  | `waiting`; `alert` if another source holds the pet |
| Permission denied, step retried, re-plan         | `confused`                                       |
| Plan completed and verified; commit, merge, tests pass | `celebrating`                              |
| Context compaction                               | `eating`                                         |
| Schedule fires while idle                        | `waking` (if asleep), then `working`             |
| User pats or clicks the pet                      | `petted`                                         |
| Idle past the sleep threshold / while idle       | `sleeping` / `fidget` every 20–60 s              |

Look directions map sources to screen positions: the active session's panel, the agent tree
row of a subagent, or the Projects panel for another project.

## Imperium extensions (optional)

Pixel Pets ignores unknown top-level fields, so Imperium adds an optional `imperium` object to
`pet.json`. A pet without it behaves exactly as the format defines.

```json
{
  "imperium": {
    "bindings": [
      { "event": "telemetry.call.completed", "when": "tokens_per_sec > 80", "animation": "walk-right" },
      { "event": "budget.warning", "animation": "alert" }
    ],
    "behaviour": "behaviour.wasm",
    "scope": "project"
  }
}
```

- **`bindings`** remap or add triggers for any hook or telemetry event, including custom
  animations (rows 22+).
- **`behaviour`**: an optional sandboxed WASM module (no I/O beyond the pet API), a relative
  file name inside the pet folder. It runs only with `pets.behaviours` on
  ([Behaviours of pet packages](#behaviours-of-pet-packages-implemented)); mods ship their own
  ([WebAssembly behaviours](#webassembly-behaviours-implemented)).
- **`scope`**: `global` (one pet for everything, default), `project`, `session`, or `agent`
  (a small pet per agent in the agent tree).

## Rendering and options

- Desktop: the [Nursery](#imperium-nursery) mod's panel (a Pet module that can live in any panel,
  [07](07-desktop-ui.md#modules-inside-panels)), plus the floating overlay. Frames are cropped from strips and scaled with nearest-neighbour;
  `prefers-reduced-motion` shows first frames only.
- Options follow the Pixel Pets plugin: `pet`, `sleepAfterMinutes`, `fidget`, `size`,
  `petsDir` (Imperium accepts a list of pet folders), plus `overlay` and `scope`.
- Terminal: `imperium pet [--graphics auto|kitty|sixel|blocks|text] [--scale N]`. `auto` takes
  Kitty graphics when the environment names a terminal that has them, Sixel when the terminal's
  device-attributes reply lists it, else half blocks, and text in a terminal nothing is known
  about. `p` pats the pet, `h` hides or shows it, `q` leaves. On Windows keys need Enter, and
  Sixel must be asked for. When the output is not a terminal, one line is printed for each change:
  `<time> <pet> <animation>[ hidden]`. `imperium pet list` lists the installed pets. Text from a
  pet package is printed with control characters replaced.
- Protocol: `pet.list`, `pet.install`, `pet.select`, `pet.state` (subscription), and
  `pet.interact`. Pets follow the extension permission model
  ([06](06-extensibility.md#permissions-model-for-extensions)) and see agent status events only,
  never transcript content.

## Imperium-Nursery

`mods/imperium-nursery` is a UI mod, bundled and on by default (Settings → Mods turns it off),
that is the desktop's pet panel: it puts many pets on screen, each with its own copy of the
behaviour arbiter ported from Pixel Pets. It contributes two panels. The **Nursery** docks in
the left column where the Pet panel used to be and holds **your pet** (always there, chosen with
the "Your pet" select, and following only the session selected in the app, so no session's activity moves another session's pet),
**one pet per unarchived session** (persistent agent sessions have none and are not followed by your pet; labelled with the session title, with a badge for its
working subagents; it pops in when the session is created, walks out when the session is
archived and returns when it is unarchived) and **extra pets** you put in with an optional
nickname and take out again. A session's pet is its environment's default pet
(`EnvironmentInfo.pet`, set in the environment window) when that is installed, else the "Pets"
setting (a mix, one pet, or the same as yours). The **Session nursery** has one pet per agent of
the selected or pinned session, with a count of working subagents. Pets idle, roam, sleep and
play `petted` when clicked; a press that moves picks a pet up and drops it where the pointer is released (kept inside the room; arrow keys nudge a focused pet), and it roams on from there. Each panel is one shared room
that fills it: no cages, the pets walk anywhere in it and may overlap, newer ones in front of older ones (sessions by their `created_at`). It reads session
snapshots and events, the installed pets and its own storage through the
[mod SDK](06-extensibility.md), maps events as in [Event mapping](#event-mapping), and sees status only, never
transcripts. Free pets roam the whole room, walking to a spot, pausing and walking on,
and also play: now and then (every 15 to 45 seconds) any two free pets, usually the nearest
pair, act out a short scripted interaction (greet, chase, high-five, nap together, show-off),
first walking across the room to each other when they are far apart; two pets that happen to
pass close may greet. Pets at work stop where they are and never play, any real event or a pat
ends a play at once, and with `prefers-reduced-motion` nothing walks or plays and the pets
stand spread out. A "Play" checkbox in each panel switches play off (the `play` setting). See the mod's `README.md` for the details.

## WebAssembly behaviours (implemented)

A mod ships a behaviour as a small WebAssembly module and the host runs it sandboxed in the mod's
frame; the bundled Nursery uses one (`wander`) when its **Roaming** setting says so, to move free
pets and have them wave or jump now and then, instead of the built-in roaming. The module gets a
pet's state and a seeded random number through a few words of its own memory and answers with a
velocity and an optional one-shot; it cannot reach anything else, runs a provably bounded number
of instructions per tick, is deterministic for a seed, and is stopped and reported if it traps,
runs long or answers badly (the pet then roams the built-in way). The rules, the memory layout
and why it runs in the webview are in
[06](06-extensibility.md#webassembly-pet-behaviours-implemented).

## Behaviours of pet packages (implemented)

A pet package is not covered by a mod's approval, so its module runs only when the user turns
`pets.behaviours` on (off by default; no agent may set it, and a command that would is asked
about). It applies at the next daemon start and to the selected pet only. The daemon resolves
`imperium.behaviour` inside the pet folder (links followed; `..` and absolute names refused),
reads it once and runs those bytes, sandboxed in an interpreter with metered fuel.

It is ticked once a second on a task of its own. The memory words are those of a mod's behaviour
([06](06-extensibility.md#webassembly-pet-behaviours-implemented)): input words 0-11 (ABI
version 1, milliseconds since the last tick, tick count, animation index, flags `free` 1 or
`busy` 2, quiet milliseconds, then position and bounds, which are zero here) and output words
16-18 (shot, vx, vy; the daemon moves nothing, so the velocity is ignored). The host clears words
0-31 before every tick. The only import is `imperium.rand`. A shot (`waving`, `jumping`,
`celebrating`, `fidget`) plays only over an idle pet, and any state or reaction of the daemon or
a session replaces it.

The limits are those of a mod's behaviour, checked before anything is compiled: at most 4096
bytes, 2 memory pages, 64 functions, 64 locals per function and 32 globals; no tables, element
segments, start function, recursion, `call_indirect`, `memory.grow`, floating point or 64-bit
arithmetic. Loops are allowed, because every tick has 100,000 fuel, which also bounds its time.
A module that is refused, traps, runs out of fuel or asks for a reaction that does not exist is
not run again until the daemon restarts: the daemon logs it once and sends one `pet.problem`
notification (`pet_id`, `reason`). The rest of the pet goes on.

## Creating pets

The Pixel Pets skills (`hatch-pet`, `import-codex-pet`, `pet-format`) are Agent Skills, so
they run in Imperium directly; image generation routes through the
[media backends](09-media-generation.md). Imperium validates packages in Rust against the same
rules as `tools/validate_pet.py`.
