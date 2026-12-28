# End-to-end checks

The desktop interface driven in Chromium and WebKit against a fake daemon. Run with
`pnpm --filter @imperium/desktop e2e` (the `web-e2e` jobs of CI do, in four parts, through `scripts/check-web.sh e2e`).

## The harness

| File | What it is |
| --- | --- |
| `fake-daemon.ts` | A WebSocket JSON-RPC server that answers as `imperium-core` does: the handshake, what the app asks at start, `session.create` and `session.control`, and whatever a test registers with `on`. `live(sessionId)` scripts a session (turns, streamed text, tool calls, permission requests, the queue, subagents); `fail(method, message)` makes a call fail; `drop()` and `resume()` take the daemon away and bring it back. Its own checks are `fake-daemon.test.ts` (`pnpm test`). |
| `fake-data.ts` | The data journeys give the daemon, typed by `@imperium/protocol`: a model table, connectors (`fakeConnectors`), plugins (`fakePlugins`), a review with two files (`fakeReview`), local models and the runtime (`fakeLocalModels`). |
| `tauri-stand-in.ts` | Replaces Tauri's native side in the page. It keeps the documents the app stores for the life of the tab, so a reload opens as it was left, and hands a native command a test registered (`native.on`) to that test. It checks no access rule. |
| `voice-standin.ts` | The microphone and audio a test browser does not have: an empty capture stream, clips that are only counted, and a switch that refuses the microphone. Used by J8, J23 and J24. |
| `fake-harnesses.ts` | The Ratio packages and profiles `harnesses.list` reports on a fresh install (`fakeHarnesses`: Consul and Emperor can run a session, Aedile, Apparitor and Quaestor cannot), with `ratio.enabled`, `harness.select`, and an option that makes `session.create` refuse profiles with `-32005`. `profiles.spec.ts` covers the picker's other states and writes `test-results/profile-picker/<browser>-<state>-<dark or light>.png`. |
| `fixtures.ts` | The `test` to import: `daemon`, `terminals`, `native`, and the option `store` (local documents that replace the seeded settings and layout). The seed has the first-run tour skipped and every first-use tip seen. A refused `runtime_user_call` rejects with the native command's text, `imperium-core returned error <code>: <message>`. |

## Journeys

`journeys/` holds the usability journeys of the UI plan (J1 to J16 and J19, and J20: a new session on the Emperor Ratio profile, picked by keyboard and still shown after reopening; J21 to J24 too, with voice in J22 to J24, and workflows in J25 and J26) as functions over the
page and the fake daemon; `journeys.spec.ts` runs each to its end state at 1440 × 900 in the dark
theme. They select by role and accessible name, never by class, so restyling does not break them.

After a journey's last step, in reduced-transparency mode:

1. `transparency.ts`: no element computes a `backdrop-filter`, and the `--glass-*` tokens and the
   elements painted with them are opaque (`APP_GLASS`: the app's tokens, and the selectors read from
   `packages/ui/src/styles/glass.css`). `transparency.spec.ts` proves both halves twice, against
   `glass-fixture.css` and against the app: they pass in reduced mode and under forced colours (with
   the setting on Glass), and fail in glass mode.
2. `a11y.ts`: axe-core (WCAG 2.1 A and AA) reports no serious or critical violation.
3. `matrix.ts`: a screenshot in dark, light and reduced transparency at 1440 × 900, 1024 × 700 and
   560 × 800, under `test-results/matrix/<browser>/<journey>/`. A journey may name more sizes
   (`extraSizes`): J13 adds 860 × 900, the window that exactly fits the column minimums. CI keeps
   them as the `e2e-matrix-<part>` artefacts. Nothing compares them with a baseline.

`density-scale.spec.ts` is J17: the main window and its overlays at 200 % compact and 75 %
spacious, where nothing may be clipped or covered.

`forced-colours.spec.ts` is J18: J3, J5, J10 and J13 again under emulated forced colours
(Chromium only), with computed-style checks that each state differs from its neighbour.

`backdrop.spec.ts` holds the pictures the window paints of its backdrop (`src/app/backdrop`) to
the stylesheet's gradients: pixel by pixel in every palette of both themes at 1, 1.5 and 2 device
pixels per pixel, and over native glass. It does so twice: for the full-size picture a worker
draws (skipped where the engine has no canvas in a worker, as Playwright's WebKit on Windows has
not), and for the small stretched one, with the worker's canvas taken away. It also checks each
picture's size, that a resize draws it again, and that a flat backdrop (reduced transparency,
forced colours) has none. `BACKDROP_PRINT=1` prints each measurement.

## What is known to fail

Three lists record what `experimental` does not do yet, each entry assigned to the stage of the UI
plan that fixes it. A listed item that starts passing fails the run until it is removed, where the
check can tell.

| List | Holds |
| --- | --- |
| `KNOWN_GAPS` in `journeys/journey.ts` | Parts of a journey's end state the app does not reach (`knownGap`). |
| `KNOWN_VIOLATIONS` in `a11y.ts` | axe rules with serious or critical violations today, each with the elements (and, for some, the journeys) that break it. The same rule on any other element fails, as does a rule not listed; `a11y.spec.ts` proves it on a fixture page. |
| `KNOWN` in `forced-colours.spec.ts` | States that look alike under forced colours. Empty today. |

A run lists the open ones as annotations (`known gap`, `known violation`) on each test.
