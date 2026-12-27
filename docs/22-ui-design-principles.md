# 22 — UI consistency and design principles

The rules every Imperium interface follows: the desktop app, the phone app and anything served to
a browser. A feature with UI is built against this document; a brief says "follow docs/22" and a
reviewer checks the diff and screenshots against the [reviewer checks](#reviewer-checks).

**Must / should / may** carry their RFC 2119 meaning. A **must** is a merge blocker.

This document owns the rules. It does not describe screens: how the desktop interface is laid out
and behaves is [07, Desktop interface](07-desktop-ui.md), the phone is
[15, Mobile and remote](15-mobile-and-remote.md), and the tokens UI mods read are
[06, UI mods](06-extensibility.md#ui-mods).

## Status and sources

The chosen direction is **glass in two layers**. In the app, it paints its own backdrop in the
theme's palette, panes are translucent tints over it, and only floating surfaces blur what is
behind them: this was decided in the UI touch-up plan (Imperium-Research,
`docs/imperium-ai/plans/ui-touchup.md`, revision 3, signed off by the owner on 2026-12-13) and
drawn in its mock-ups (`ui-touchup/` beside the plan). Under it, where the operating system has
one, the window itself is a native translucent material (Acrylic or Mica on Windows 11;
vibrancy on macOS), so the blurred desktop shows through the backdrop's ground: the owner approved
this native layer on 2026-12-15, after seeing in-app glass alone. Everywhere else, and whenever
transparency is reduced, the window is solid. The plan lands in stages UIX/0 to UIX/8.

This document is written for the tree after UIX/1 (the navy tokens and `glass.css`) and PH/2 (the
phone shell, `apps/phone`) have merged. **The token source of truth is
`packages/ui/src/styles/tokens.css` (the ordered list of its parts in `styles/tokens/`: `base`,
`palettes-dark`, `palettes-light`, `transparency`, `accents-dark` and `accents-light`), and the list of glass surfaces is
`packages/ui/src/styles/glass.css`.** Values are quoted here so a rule can be read on its own;
when a file and this document disagree, the file wins and this document is corrected in the same
pull request.

Every rule ends with its source:

| Tag | Source |
| --- | --- |
| `[P Dn]`, `[P Xn]`, `[P Qn]` … | the plan: a decision, an audit finding, an owner answer, a goal or a node |
| `[M file]` | a mock-up page |
| `[07 Section]` | [07](07-desktop-ui.md), the named section (already implemented) |
| `[C path]` | code or a test in this repository |
| `[new]` | a rule first stated here; it follows from the others but no earlier source says it |

The components the plan added in UIX/2 (`ConfirmDialog`, `ToastHost`, `Meter`, `InfoTip`,
`SegmentedControl`) exist; a rule that names one applies now. [Known differences](#known-differences-between-the-plan-and-todays-ui)
lists where today's interface does not yet match a rule.

## Clients

| Client | Where | Notes |
| --- | --- | --- |
| Desktop | `apps/desktop` (Tauri 2 and React) | the reference client; every rule applies |
| Phone | `apps/phone`, the Tauri 2 mobile app of [15](15-mobile-and-remote.md#technology); the views of [15](15-mobile-and-remote.md) | same tokens and `@imperium/ui` components, one column, opaque surfaces until UIX/7 |
| Web | whatever a browser loads: the desktop interface in a plain browser, and the phone page the daemon serves (`crates/imperium-core/src/phone.html`) | a standalone page cannot import the token file, so it copies the values (see [consistency between clients](#consistency-between-clients)) |

## Principles, ranked

When two rules pull apart, the higher principle wins.

1. **Readable and operable by everyone, provably.** Contrast, keyboard use, names and target
   sizes are checked by tests, in every theme and mode. A look that cannot be proven accessible is
   not shipped. `[P goal 2, D1]`
2. **One system.** One token file, one set of components, one name per thing, on every client.
   A second way to draw something that exists is a defect. `[P goal 1, goal 7]`
3. **Content first, chrome quiet.** A view shows its content and at most one primary action;
   everything else is one click away, never removed. `[07 Quiet interface]`
4. **Depth has meaning.** A lighter, more opaque surface is nearer the user. Glass is a way to
   show that order, not decoration: it is never placed where text would sit on something
   unpredictable. `[P D3, D5]`
5. **State is always visible and never colour alone.** Empty, loading, failed, offline and
   waiting-for-you each have a designed state with words. `[07 Accessibility]` `[P D4]`
6. **Cheap to draw.** Nothing is blurred at rest. An effect that costs frames while a reply
   streams is removed before the look is weakened elsewhere. `[P Risks]`

## Layout and density

- **Grid.** Spacing uses `--sp-1` to `--sp-6` and `--sp-8` (4, 8, 12, 16, 24, 32, 48 px). No other gap or
  padding value. `[07 Theming]`
- **Units.** Every length derives from `--px`, and spacing, rows and controls also from
  `--space-scale`, so UI scale (50 to 300 %) and density (compact, comfortable, spacious) work.
  `[07 Theming]`
- **Raw lengths.** Outside the token file a length is a token or `calc(N * var(--px))`. The only
  raw forms allowed are `0`; `1px` and `2px` for a border, divider, outline, outline offset or
  the selected bar (a hairline stays a device hairline at every scale); `%`, `fr`, `ch` and
  viewport or container units for proportions; and a breakpoint inside an `@media` or
  `@container` condition, where a custom property cannot be used. No `rem` or `em` lengths. The
  style guard does not check lengths, so review does. `[new]` (the forms the stylesheets use
  today) `[C apps/desktop/src/styles]`
- **Panes.** Panes are separate sheets with an 8 px gutter (`--pane-gap`) between them
  and around the window edge. The gutter comes out of the panes, not the column minimums.
  `[P D5, UIX/3]`
- **Column minimums.** Sidebar 220, session 360, side columns 280 layout pixels. A view must be
  usable at its column's minimum. `[07 Narrow windows and column minimums]`
- **Adapt to the pane, not the window.** Use container queries for a pane's own layout. When
  controls do not fit, drop them into a ⋯ menu by container query; never wrap a control row onto
  several lines and never shrink text to make room. `[07 Scaling and wide displays]` `[P C1, S9]`
- **Below 600 px** the window shows one column; other panels open as sheets and a dialog becomes
  a full-screen sheet. `[07 Narrow windows and column minimums]`
- **Reading measure.** Prose is capped at `--col-max` and centred; code blocks, diffs and tables
  may use the full width. `[07 Scaling and wide displays]`
- **One primary action** per panel header, dialog footer and view. A header is one height
  (`--panel-header-h`): fold chevron, title, the primary action, one ⋯ menu. `[07 Quiet interface]`
- **Secondary actions** go in a ⋯ menu or show on a row's hover and focus. A row's single ⋯
  button rests at `--opacity-rest` (75 %; the plan drew 55 %) rather than invisible;
  hover-only reveal is allowed only for third-level tools; under a coarse pointer every control
  is always visible. `[P X7]`
- **Dense views** (a panel that needs many actions) show a compact summary with one primary
  action in a narrow column and open wide as a sheet or window. `[P P1]` `[M dense-panel.html]`

Do: put *Test connection*, *Configure* and *Remove* in a row's ⋯ menu and keep its switch
visible. Don't: nine small buttons in one block, or a footer row that wraps at 360 px.

## Surfaces and elevation

Four tiers, each one step lighter and more opaque than the one below. `[P D3]`
`[C packages/ui/src/styles/glass.css]`

| Tier | Token | Use it for | May sit over | Blur |
| --- | --- | --- | --- | --- |
| 0 | `--glass-0` | the reading surface: the session column | the backdrop only | none |
| 1 | `--glass-1` | panes: the title bar, the rails, the connection banner, a detached panel's window | the backdrop only | none |
| 2 | `--glass-2` | raised: cards, the plan and pull-request cards, queue rows, permission and question cards, the docked composer | a tier 0 or 1 pane only; it scrolls with its content | none |
| 3 | `--glass-3` | floating: menus, select lists, tooltips, every `Dialog` (the command palette is one), sheets, toasts, pickers, tips, the tour card | anything | `--glass-blur-3` |

`glass.css` is the whole list of what is glass: a surface it does not name stays on its opaque
token. The transparency check reads its selectors from that file (`APP_GLASS` in
`apps/desktop/e2e/transparency.ts`), so a selector added there is checked without another edit.

- **Text never sits directly on the backdrop.** `[P D3]`
- **The backdrop is one picture, not a gradient stack.** The desktop draws `--backdrop` once and
  paints the result, because WebKit redraws every gradient layer whenever a pane over it
  repaints; the stylesheet's gradients are the fallback. `[07 Theming]` `[C apps/desktop/src/app/backdrop]`
- **Glass reads as glass.** The backdrop's lights are seen through tiers 0 to 2: a pane tint
  that composites to its opaque partner everywhere is not glass. The tints are thin (by default
  dark: 52, 49 and 60 %; light: 56, 54 and 63 %; at the glass slider's end 40, 36 and 50 %, and
  45, 43 and 54 %) over a ground with strong lights and soft shapes (two rings and a beam, in the
  lights' own colours), and the backdrop puts a light and bare ground behind every pane, the
  session column included. This holds in every
  palette of both themes. The floor on how thin is the contrast table, never taste. Glass and
  reduced transparency must be told apart at a glance in a screenshot: measured, each pane's grey
  level (5th to 95th percentile) spreads by at least 8 levels in glass and by none in reduced.
  `[new]` (proposed after owner feedback, 2026-12-15; awaits owner sign-off)
- **A raised surface is lighter than its pane at every point of the backdrop.** Tier 2 over
  tier 1 is asserted at both ends of the backdrop in `tokenContrast.test.ts`. `[P D3]`
- **Nothing scrolls under tiers 0 to 2.** A raised surface scrolls with its pane. The composer is
  docked: the transcript's scroll area ends at the composer's top edge with a 24 px fade mask,
  and its bottom padding is at least the mask height. `[P D3, Q13]` `[M chat-composer.html]`
- **Only tier 3 blurs**, and only tier 3 may have arbitrary content behind it, so it is
  near-opaque (92 % by default, never under 90 %). `[P D3]`
- **The desktop is arbitrary content too.** Under native glass the backdrop's ground lets some
  of the desktop through, so every tier is proved readable over a pure white and a pure black
  desktop, in every palette, at the corners and midpoints of both sliders, **up to the window
  slider's safe limit** (15 % of the ground given up; `WINDOW_SAFE_LIMIT`). The default is inside
  it. `[new]` (owner decision, 2026-12-15) `[C apps/desktop/src/settings/glass.ts]`
- **The one exception to the contrast floors: window transparency past the safe limit.** The
  owner allows the window slider to go on to 100 %, where none of the ground is left, as the
  user's own choice (decided 2026-12-15, "allow below AA at the top"). It applies to this slider
  only, and only on these terms:
  - the safe limit is marked on the slider, and while the value is past it Settings shows, in
    words with an icon, that some text may be hard to read over bright or busy desktops;
  - body text is still held: past the limit tiers 0 to 2 keep a floor of opacity that rises to
    70 %, so `--text` stays at 4.5:1 and secondary text at 3:1 on every pane, card and floating
    surface over a white or a black desktop (`tokenContrast.test.ts` asserts both);
  - nothing else is promised there: secondary text may be under 4.5:1, and accent-coloured text,
    status colours, state layers and control edges are not checked;
  - reduced transparency still makes the window solid, whatever the slider says;
  - no other control may trade contrast for looks on the strength of this. `[new]` (owner
    decision, 2026-12-15) `[C apps/desktop/test/tokenContrast.test.ts]`
- **Two sliders, independent up to the safe limit.** *Window transparency* is how much of the backdrop's ground is
  given up to the desktop; at 0 the native effect is off and the window is solid. *Glass
  transparency* is how thin the panes are over the backdrop; at 0 they are opaque, and its end
  is the most that stays readable. Up to the safe limit neither touches the other; past it the
  panes' floor may hold them thicker than the glass slider asks. Reduced transparency makes both
  solid. They reach the stylesheet as two
  fractions, `--window-t` and `--glass-t`, which `tokens.css` turns into `--backing-alpha` and
  the tiers' alphas: a component never reads a slider. `[new]` (owner decision, 2026-12-15)
- **Scrolling code blocks, diffs and tables** use opaque `--code-bg` or tier 0, never their own
  blur or their own translucent tint. `[P D3]`
- **Feature CSS never writes `backdrop-filter` or a `--glass-*` token.** A feature gets its tier
  by using a shared component or class that `glass.css` already names (`.card`, `Dialog`, `Menu`,
  `Select`, `Tooltip`, a sheet). A new kind of surface is added to the matching tier's selector
  list in `glass.css`, with its tier named in the pull request; it is never given glass from its
  own stylesheet. `[P D2, goal 3]` `[C packages/ui/src/styles/glass.css]`
- **Opaque tokens stay opaque.** `--bg`, `--surface`, `--surface-raised`, `--surface-sunken` and
  `--surface-overlay` are opaque colours and stay the contract for mods, the loading screen, a
  solid window and `color-mix`. Never make one translucent. Native glass does not change them:
  it thins the backdrop's ground (`--backing-alpha`), which is not one of them. `[P D2]`
- **Shadows** only on tiers 2 and 3, from `--elev-1` to `--elev-3` in the surface's own
  stylesheet (`glass.css` sets none). A pane has an edge (`--glass-edge`), not a drop shadow.
  `[P D5]`
- **No nesting of the same tier.** A card inside a card, or a pane inside a pane, uses a border
  or a sunken well (`--surface-sunken`, `--code-bg`), not a second raised tint: tier 2's contrast
  is computed over tiers 0 and 1 only. `[new]` (follows from D3's "may sit over" column)

Do: a permission request as a tier 2 card in the transcript. Don't: a translucent sticky bar
with text that the transcript scrolls under.

## Colour and tokens

- **Never a raw colour, font size, weight, radius, shadow, duration, layer, opacity, blur or
  letter-spacing** outside the token file. `styleTokens.test.ts` fails on a literal of any of
  them (lengths are the [raw lengths](#layout-and-density) rule). `[07 Theming]`
  `[P goal 1, X12]` `[C apps/desktop/test/styleTokens.test.ts]`
- **Use the token for its role**, not for its value: `--text`, `--text-muted`, `--text-subtle`
  for text; `--border` and `--border-strong` for decoration; `--border-control` for the edge of
  an input, select, checkbox or switch; `--danger`, `--ok`, `--warn` (with their `-soft` washes)
  for status; `--link` for links; `--code-bg` for code blocks, diffs and terminals;
  `--opacity-faint`, `--opacity-disabled` and `--opacity-rest` for the three allowed opacities.
  `[07 Theming]` `[P D4, X12]`
- **Contrast floors.** Text and secondary text 4.5:1; focus rings, control edges and meaningful
  icons 3:1 (one owner-approved exception: window transparency past its safe limit, under
  [surfaces and elevation](#surfaces-and-elevation)). They hold in dark, light and reduced transparency, in every palette, for every accent, on every opaque
  surface and on the worst-case composite of every glass tier, including a row that is selected,
  hovered or pressed. `tokenContrast.test.ts` computes them; a new token or a new surface pairing
  is added to that test in the same pull request. The margins are thin by design, so do not spend
  them: over every palette, both sliders and both desktops, with the white accent the lowest
  text ratio is 4.64 (subtle text on a selected, pressed row, Mint), and accent-coloured text on
  a selected layer is as low as 4.51 (blue, Navy with solid panes) and 4.54 (teal, Peach). The test also holds `--danger`, `--ok` and `--warn` to 4.5:1 as text on their own
  `-soft` fills, and the weakest text colour at `--opacity-rest` to 3:1, which is what a resting
  mark needs; `--opacity-disabled` and `--opacity-faint` are for things that need not be read.
  `[P goal 2]`
  `[C apps/desktop/test/tokenContrast.test.ts]`
- **The accent is white by default** (in light, the palette's deepest ink), with twelve other accents selectable, so
  the accent cannot carry meaning by hue. `[P D4]`
  - A link is `--link`, never the accent.
  - A selected row is the accent wash (`--accent-soft`) **and** a 2 px accent bar **and** medium
    weight.
  - A filled accent button is the view's one primary action; never use the fill for selection.
    `[P Risks]`
- **State layers.** Hover, focus and press are `--state-hover`, `--state-focus` and
  `--state-press` (8, 10, 12 % of the on-surface colour in dark). On a selected row,
  `--selected-hover` or `--selected-press` **replaces** the wash; a state layer is never stacked
  on the wash. A selected row with keyboard focus paints `--selected-hover` and the focus ring.
  `[P D4, D5]` `[M index.html, States]`
- **Status is never colour alone**: a badge or notice carries words and an icon, and a status dot
  has a label. `[07 Accessibility]`
- **Data colours** (the context chart's `--ctx-*`, project and accent pickers) are the only
  exemption from the one-accent rule; they still come from tokens. `[07 Theming]`
- **Mods** read `--bg`, `--panel`, `--fg`, `--muted`, `--border`, `--accent`, `--ok`, `--danger`,
  `--space` and `--radius`. These names and their meaning never change. `[P goal 6]`
  `[07 Theming]`

Do: `color: var(--text-muted)`. Don't: `color: #c0c8dc`, an opacity to mute text (it breaks the
computed contrast; use `--text-muted` or `--text-subtle`), or `color: var(--accent)` for a link.

## Typography

One family for the interface (`--font-ui`, Inter Variable, bundled) and one for code
(`--font-code`). Six sizes, three weights, three line heights. `[07 Theming]`
`[C packages/ui/src/styles/tokens.css]`

| Token | Size at 100 % | Role |
| --- | --- | --- |
| `--fs-xs` | 11 px | label, small: badges, captions, keyboard hints |
| `--fs-sm` | 12 px | label: secondary text, meta, table cells |
| `--fs-md` | 13 px | body, UI: controls, rows, field labels, panel header titles (`.panel-header h2`) |
| `--fs-base` | 15 px | body, reading: transcript prose (as `--fs-prose`) |
| `--fs-lg` | 17 px | title: section titles |
| `--fs-xl` | 22 px | headline: dialog titles, empty-state headings |

- Titles are `--fw-semibold` (600); a selected row and emphasis are `--fw-medium`; everything
  else is `--fw-regular`. No other weight. `[P D5]`
- Prose uses `--fs-prose` and code `--fs-code`, never `--fs-base` or `--fs-md` directly, so the
  user's prose and code scales apply. `[C packages/ui/src/styles/tokens.css]`
- No text below `--fs-xs`. `[new]` (it is the smallest step of the scale)
- `--tracking-caps` on small uppercase group labels is the only letter-spacing, with
  `--tracking-brand` for the wordmark. `[P X12]`
- Truncate with an ellipsis and keep the full text in a `Tooltip`; never truncate the only copy
  of an error, a command or a path the user must act on. `[P X2]` `[new]` (the second half)

## Spacing, shape and size

`[P D5, Q9]` `[C packages/ui/src/styles/tokens.css]` (which shape uses which step)

| Token | Value | Use |
| --- | --- | --- |
| `--radius-xs` | 6 px | badges, keys, inline code |
| `--radius-sm` | 8 px | inputs, selects, menu items |
| `--radius` | 12 px | cards, rows, menus, popovers, message bubbles |
| `--radius-lg` | 16 px | dialogs, panes |
| `--radius-xl` | 22 px | the composer, sheets |
| `--radius-full` | 999 px | buttons, chips, pills, switches |
| `--control-h-sm` / `--control-h` / `--control-h-lg` | 24 / 32 / 40 px | small, default and large controls; a row is a control tall (`--row-h`) |
| `--touch-min` | 44 px | the floor of `--control-h` and `--row-h` under `(pointer: coarse)` |

The mock-ups drew cards and bubbles at 16 px and dialogs at 22 px; the token file's assignment
above is the rule.

- Buttons and chips are pills. `[P Q9]`
- Radii follow the UI scale, not density. `[07 Theming]`
- A nested corner is never larger than its container's (a card in a pane, an input in a card).
  `[new]` (the scale above is ordered that way)
- No one-off size on a button: `.small`, `.icon-only`, `.panel-tool` and `.row-tool` cover the
  cases. `[07 Quiet interface]`

## Iconography

- Every icon is a Lucide line icon from `lucide-react`, at the one stroke width set by
  `LucideProvider`. No other icon set, no hand-drawn SVG for a control, no text symbol standing in
  for an icon (an arrow, a ×, a ✓). `[07 Theming]` `[P C9]`
- Size comes from `--icon-sm`, `--icon` or `--icon-lg` and follows the text beside it.
  `[07 Theming]`
- An icon beside a label is hidden from screen readers. An icon-only button is an `IconButton`,
  which cannot be built without a `label`; the label is its accessible name and its tooltip.
  `[07 Theming]`
- One icon means one thing across the app; reuse the icon an existing command already has.
  `[new]`
- An icon that carries meaning reaches 3:1; a status icon is paired with a word. `[P goal 2]`
- Content imagery (project glyphs, pet sprites, model and provider marks) is content, not
  iconography, and is exempt. `[new]`

## Component reuse

Look in this order before writing markup or CSS for a control: `[P goal 7]` `[07 Theming]`

1. `@imperium/ui` (`packages/ui/src/index.ts`): the primitives `Dialog`, `Menu`, `Select`,
   `Switch`, `Tabs`, `Tooltip`, `Field`, `IconButton`, `Kbd`, `LoadingState`; `ConfirmDialog`
   (with `useConfirm`), `ToastHost`, `InfoTip`, `SegmentedControl` and `Meter`; and `ApprovalCard`,
   `Badge`, `EmptyState`, `Markdown`, `Notice`, `ThinkingBlock`, `ToolCall`, `ToolGroup`,
   `ToolState`, `WaitLine`. The desktop's `components/` re-exports the primitives under their old
   paths.
2. The CSS classes `.table`, `.card`, `.row-tool`, `.row-more`, and the button classes `primary`,
   `ghost`, `danger`, `small`.
3. Only then a new component.

Rules:

- **Never use** a native `<select>`, `window.alert`, `window.confirm`, or a native `title`
  attribute as the only carrier of information. Use `Select`, a toast or `Notice`, a dialog
  (`ConfirmDialog`), and `Tooltip` or `InfoTip` or inline helper text. `[P X1, X2,
  goal 4]` `[07 Theming]`
- **A component takes `className` for layout only**, never colour or size. `[07 Theming]`
- **Add a component when** the same markup and rules would otherwise exist in two places, or an
  interaction needs a WAI-ARIA pattern no existing component implements. A one-off arrangement
  of existing components is a view, not a component. `[new]`
- **Put it in `packages/ui`** when the phone needs it or two apps would draw it; otherwise beside
  its only user. A `packages/ui` component is presentational: data and callbacks in, no settings,
  command registry or daemon access. `[C packages/ui/src/index.ts]`
- **A new shared component** follows its WAI-ARIA pattern, has a `node --test` render test, uses
  tokens only, and is listed in [07](07-desktop-ui.md#theming) (Shared components) in the same
  pull request. `[P UIX/2]`
- **One of each.** One composer, one approval card, one meter, one toast host. A second
  implementation of something in the lists above is a defect. `[P C6, N1, P3]`
- While the touch-up is in flight, `packages/ui` is written only by its stages UIX/1, UIX/2 and
  UIX/8; other work that needs a change there asks root for it. `[P Path sub-areas]`

## States

Every view that loads or lists data designs all five. A missing state is a defect, not polish.

| State | Rule | Source |
| --- | --- | --- |
| Empty | `EmptyState` with an `icon`, one sentence and an `action` that does the next step. Never prose that tells the user where to click. | `[P X10]` |
| Loading | `LoadingState`: the spinner shows after 300 ms so fast loads do not flash. Keep the frame (header, toolbar) drawn while content loads; do not move layout when it arrives. | `[07 Theming]`; second sentence `[new]` |
| Error | Where it happened: a `Field` error on the input; a `danger` `Notice` (`role="alert"`) in the view; a toast for a failed action with no place of its own. Say what failed and offer the next step (retry, open settings). Never a native dialog, never only the console. One status area per card showing the most severe, not a stack of notices. | `[P X1, C11, journeys]` `[07 Theming]` |
| Offline | The connection banner: `role="alert"` on failure, one primary action, the rest under *Details*. An action tried while offline fails with a toast; it is never dropped silently. Views keep their last content; they do not blank. | `[P S6, J15]`; last sentence `[new]` |
| Waiting for the user | The shared `ApprovalCard` everywhere a decision is asked: who asks (session, environment), the exact command or change in a code well, the scope, then *Allow* and *Deny* with the "always" choices one step away. An answered card names the decision. A count of waiting approvals is visible at every window width. | `[P N1, C5, S5, Q7]` `[07 Quiet interface]` |

Also:

- **Disabled.** A disabled control shows its reason as visible text beside it or as helper text,
  not only in a tooltip. `[P X2, W4, UIX/5]`
- **In progress.** A control whose meaning changes while work runs changes its label (*Send*
  becomes *Queue*). `[P C8]`
- **Destructive.** A destructive action is a `danger` button, confirmed in an app dialog that
  names the thing; it is never the primary action of a view. `[P X1, J19]` `[07 Quiet interface]`
- **Saving.** Settings save each change at once and show *Saved*. A dialog that edits one object
  has *Save* and *Cancel*. There is no *Apply*. `[P X3]`
- **Overlays return.** Closing an overlay returns focus, and the user, to where they were;
  opening a window from a dialog does not lose the dialog. `[P X4]` `[07 Accessibility]`

## Motion

`[P D5, X8]` `[07 Theming]`

| Token | Value | Use |
| --- | --- | --- |
| `--dur-fast` | 120 ms | hover, press, colour, tooltips, scrims |
| `--dur-base` | 200 ms | menus, popovers, sheets entering, an unfolded panel's body, a row or message arriving, a change of view (the cross-fade), a dialog or sheet leaving |
| `--dur-slow` | 300 ms | dialogs entering |
| `--ease-standard` | | state and position changes; the cross-fade of a change of view, a dialog or sheet leaving included |
| `--ease-enter` | emphasized decelerate | dialogs, sheets, toasts, rows and messages entering |
| `--ease-exit` | | an element's own exit transition (none today: what leaves, leaves through the cross-fade or at once) |

- Things enter and leave with a transition. Exit uses `@starting-style` and
  `transition-behavior: allow-discrete` as progressive enhancement: where unsupported the element
  simply disappears, and a component is never kept mounted just to animate out. `[P X8]`
- **A change of view cross-fades.** Choosing another session, a dialog's page, a tab, and
  closing a dialog or sheet (Esc, its close button or its scrim) go through `viewTransition`
  (`@imperium/ui`), which uses the View Transitions API: the old picture fades into the new one
  over `--dur-base`. A feature that swaps a whole view calls it; it never writes its own
  cross-fade, never names a `view-transition-name` (a named part paints above a dialog that is
  fading out) and never calls it from a timer or a stream, only from the user's own action.
  Under reduced motion it starts no transition. `[new]` (proposed after owner feedback,
  2026-12-15; awaits owner sign-off) `[C packages/ui/src/motion.ts]`
- **Only a swap that keeps its layout cross-fades.** Where content moves (folding a panel, a
  reorder, a resize) the two pictures would show it twice, so it is never routed through
  `viewTransition`: the content moves at once and what appeared animates by itself (an unfolded
  panel's body fades in). `[new]` (review finding, 2026-12-15; awaits owner sign-off)
- **Entering uses `--ease-enter`, a state change `--ease-standard`.** A transcript entry, a
  queued message and a toast rise in. A row fades in only when it joins a list that is already
  showing (`useJoined`): the rows a list starts with, and those of a list that mounts again,
  appear at once. `[new]` (awaits owner sign-off)
- Animate `opacity` and `transform` only. Never animate a blur radius, the size of a blurred
  surface, or a layout property on a list that can be long. `[new]` (from the blur budget)
- Motion explains a change (where a sheet came from); it never delays input. No animation longer
  than `--dur-slow` except the looping status indicators (`--dur-pulse`, `--dur-spin`). `[new]`
- **Reduced motion** (the system preference, or Settings → Appearance → Reduce motion, which sets
  `.reduce-motion` on the root): no animation, no transition, no smooth scrolling; elements settle
  in their final state at once. This is done once in `base.css`; a component must not need its own
  rule, and must not hide information behind an animation finishing. `[07 Theming]`
- **Reduced transparency** (`data-transparency="reduced"`, from the setting `system | glass |
  reduced`; `system` follows `prefers-reduced-transparency` and `prefers-contrast: more`; forced
  colours always reduce): every element computes `backdrop-filter: none`; the tints `--glass-0`
  to `--glass-3` become opaque surfaces (`--surface`, `--surface-raised`, `--surface-overlay`),
  `--backdrop` is flat `--bg`, `--glass-edge` becomes `--border-strong`, the blur is `0px` and
  the shine draws nothing. Both transparency sliders are then 0 whatever was chosen, the
  window's native effect is turned off and the window is solid. Layout does not move: gutters and radii stay. Components never branch
  on the mode; they use the tokens. `[P goal 3, Reduced transparency]`
  `[C packages/ui/src/styles/tokens.css]`

## Accessibility floor

The floor is **WCAG 2.2 level AA**. All of these are **must**. `[07 Accessibility]` unless
tagged; the 2.2 floor itself is `[new]` (the plan says WCAG AA, and its checks ran 2.1).

- **Keyboard.** Every control is reachable with Tab and works with the keys of its WAI-ARIA
  pattern. A dialog or sheet moves focus in, traps it, closes on Esc and returns focus to its
  trigger. A hover-revealed control appears when tabbed to. Every feature is usable with no
  pointer. `[P J14]`
- **Focus.** The one global rule draws the ring: 2 px `--focus`, offset 2 px. Do not write
  `outline: none`, except on a container that takes focus from script or whose child draws the
  ring. Use outlines, not shadows, so the ring survives forced colours.
- **Names.** Every control has an accessible name; `Field` ties label, hint and error to an
  input; an icon-only button is an `IconButton`. A control moved into a menu keeps its name.
- **Roles for live content.** A failure is `role="alert"`; progress and success are
  `role="status"`; a meter is `role="meter"` with value text. `[P S6, P3, UIX/2]`
- **Contrast.** The floors in [colour and tokens](#colour-and-tokens).
- **Target size (2.5.8).** At least 24 px on a fine pointer at every density (`--size-floor`);
  at least 44 px under `(pointer: coarse)` (`--touch-min`). `[P D5, F2, UIX/7]`
- **Focus not obscured (2.4.11).** The focused element is never fully hidden by a sticky header,
  the docked composer, a toast or another floating surface; scroll padding accounts for them.
  `[new]`
- **Dragging (2.5.7).** Everything done by dragging (a divider, moving a panel, reordering) also
  has a single-click or keyboard way, such as the panel menu's *Move…* entries.
  `[07 Quiet interface]` `[new]` (as a general rule)
- **Content on hover or focus (1.4.13).** A tooltip or popover that opens on hover or focus
  closes on Esc without moving focus, stays while the pointer is over it, and stays until
  dismissed or no longer relevant. `[new]`
- **Redundant entry (3.3.7) and accessible sign-in (3.3.8).** A flow never asks again for what
  the user already gave in it; a code or secret field accepts paste and password managers, and no
  step is a memory or puzzle test. `[new]`
- **Reflow and text spacing (1.4.10, 1.4.12).** No two-way scrolling at the narrowest layout
  except in code, diffs and tables; nothing clips when line, paragraph and letter spacing are
  raised by a user style. `[new]`
- **No hover-only or title-only information.** `[P X2, X7, goal 4]`
- **axe clean.** The axe pass reports no serious or critical violation on every journey's end
  state. A new violation is fixed, not added to `KNOWN_VIOLATIONS`. Its tags today are WCAG 2.0
  and 2.1 A and AA (`wcag2a`, `wcag2aa`, `wcag21a`, `wcag21aa`), so it checks none of the 2.2
  additions: 2.4.11, 2.5.7, 2.5.8, 3.3.7 and 3.3.8 are reviewed by hand (see
  [reviewer checks](#reviewer-checks)), as is 1.4.13, which axe cannot judge. axe also cannot
  judge contrast over a gradient or a blur, so contrast is asserted by axe in reduced
  transparency and by `tokenContrast.test.ts` for glass. `[C apps/desktop/e2e/a11y.ts]`
  `[P UIX/0]`
- **Forced colours.** A component's own stylesheet has no `@media (forced-colors: active)`
  block. There are three places for one: `forced-colors.css` (how each state is drawn: a state
  shown by a soft background gets a system-colour border or outline), `tokens.css` (the glass
  tokens take their opaque values) and `glass.css` (no `backdrop-filter`). Each state must differ
  from its neighbour. `[07 Accessibility]` `[C apps/desktop/e2e/forced-colours.spec.ts]`
- **Scale.** Nothing clips or overlaps at 200 % UI scale with compact density, or at 75 % with
  spacious. `e2e/density-scale.spec.ts` (journey J17) checks the main window, the command
  palette, Settings and Extensions at both, at the three window sizes. `[P J17]`

## Copy and tone

- **Plain, short, specific.** Say what the thing is or does in the user's words. No schema or
  internal names as labels (*Workflow*, *Isolation*, a panel id). `[P W1, X5]`
- **Sentence case** for every label, title, button and menu item (*New session*, *Jump to
  latest*). `[C apps/desktop/src]` (the convention in use)
- **British spelling** in interface text and docs (*colour*, *centre*), as the repository does.
  `[C apps/desktop/src/settings/fields.ts]`
- **One name per thing.** The background service is *Imperium Core* in the interface (not
  imperium-core, imperiumd or daemon). A permission decision is *Allow* / *Deny* (not Approve /
  Decline). Themes are *Dark* and *Light*. Before naming something, search the interface for the
  existing word. `[P Q7, Q10, X5]`
- **Buttons are verbs** naming the outcome (*Save*, *Install*, *Delete session*), not *OK* or
  *Yes*. A menu item that needs more input before it acts ends with an ellipsis (*Move…*).
  `[new]` (the convention in use: [07](07-desktop-ui.md#quiet-interface-implemented))
- **Errors** say what happened and what to do next, with no blame and no raw code as the only
  text; details (the exact error) are available on demand. `[new]`
- **Empty states** offer the action; they do not describe the interface ("Start one with +
  above"). `[P X10]`
- **Placeholders are examples or one short prompt** (*Filter models*), never the only label and
  never the home of shortcut hints, which get a hint row. `[P P6, C7]`
- **Unset values** read "Default: value", not "—" or "not set". `[P W3]`
- **Numbers and status** carry their unit and words (a cost, a size, *Loaded*), never a bare
  colour or figure. `[07 Accessibility]`
- **Tone:** calm and factual. No exclamation marks, no jokes in errors, no marketing voice.
  `[new]`

## Consistency between clients

- **Same tokens.** Every client imports `@imperium/ui/styles/tokens.css`. A standalone page that
  cannot import (the served phone page) copies the values into its own tokens with the same
  names and is updated when they change; it never has its own palette. The phone app's shell
  does not import the token file yet. `[P goal 7, F1]`
- **Same components** for the same job: an approval is the `ApprovalCard`, a tool call is
  `ToolCall`, a status is `Badge`, on every client. `[P goal 7]`
  `[C packages/ui/src/index.ts]`
- **Same words.** The [copy](#copy-and-tone) names apply everywhere. `[P Q7]`
- **Layout differs, the system does not.** The phone has its own layout: one column, sheets,
  touch sizes (44 px), no hover-revealed control. It does not get its own colours, type scale,
  radii or icons. `[P F2, UIX/7]`
- **Phone glass.** The phone uses the tier tints at higher opacity and blurs tier 3 only; its
  values are set and measured in UIX/7. `[P F3]`
- **Pointer, not platform.** Branch on capability (`(pointer: coarse)`, a container's width), not
  on which app is running, so the desktop interface in a narrow or touch window behaves like the
  phone. `[P D5, F2]` `[new]` (the wording)
- **Capability differences are stated, not hidden.** Where a client cannot do something (a phone
  has no Files or Terminal panel), the entry is absent, not present and broken.
  `[C docs/15-mobile-and-remote.md]`

## Theming

- **Themes are token sets** keyed on root attributes: `data-theme` (`dark`, `light`; *System*
  follows the OS), `data-dark` and `data-light` (each theme's palette; both are always set),
  `data-accent` (thirteen accents), `data-transparency`,
  plus UI scale, density and the prose and code scales. A component never reads the theme in
  script to choose a colour and never branches on a mode. `[07 Theming]` `[P D2]`
- **Every UI change is checked in dark, light and reduced transparency**, at 1440 × 900,
  1024 × 700 and 560 × 800. `[P Usability journeys]` `[C apps/desktop/e2e/matrix.ts]`
- **Light is a first-class theme**, not an inversion: it has its own values for every token and
  its own contrast table. A colour that only works in dark is a defect. `[P Design tokens]`
- **A palette is one token set.** It replaces the surfaces, the backdrop and its glows, the glass
  tints, the link and (in light) the inks, and nothing else; it is never a second stylesheet or a
  branch in a component. A new palette is added to its theme's part of the token stylesheet
  (`tokens/palettes-dark.css` under `:where([data-dark="…"])`, or `tokens/palettes-light.css`
  under `:where([data-light="…"])`, with the ink its white accent inverts to in
  `tokens/accents-light.css`), to `settings/palettes.ts`, `boot.css`, `boot.js` and `main.rs`;
  the contrast test then runs on it without another edit, and `boot.test.ts` fails until the
  copies agree. `[new]` (owner request, 2026-12-15) `[C apps/desktop/src/settings/palettes.ts]`
- **A new token** is added in the token file with a dark value, a light value and, if it is
  translucent, a reduced-transparency value; with a comment naming its role; and with its
  contrast pairings in `tokenContrast.test.ts`. `[P D2, UIX/1]`
- **No white flash, and no bare glass.** The theme, its palette and both sliders are applied
  before first paint; the loading screen (`boot.css`, `boot.js`), `palettes.ts`, `main.rs` and
  `tauri.conf.json` repeat each palette's `--bg` and are held together by `boot.test.ts`. A
  change to a `--bg` changes all of them. The window always opens solid, in that `--bg`, and
  becomes native glass only when the page has painted and asks for it, so the desktop is never
  seen through an unpainted window. `tauri.conf.json` gives the window no colour of its own: a
  build-time colour is repainted under a transparent window on every redraw and would tint the
  glass. `[07 Loading screen and no white flash]`
- **Mod frames** are built with opaque token values and the resolved `color-scheme`. `[P D2]`
  `[07 Theming]`

## Performance budget for blur

`[P Risks, UIX/1]` unless tagged.

- **Budget:** p95 frame time at or under 16.7 ms while a reply streams, at 1440 × 900 and
  3840 × 2160, with glass on. A change that adds or enlarges a blurred surface records this
  measurement, glass against reduced, in its pull request.
- **Nothing is blurred at rest.** Tiers 0, 1 and 2 have no `backdrop-filter`. Only tier 3 blurs,
  and only while it is open.
- **Never blur over streaming or scrolling content at rest.** If a design needs a surface that
  content scrolls under, it is tier 3 (transient) or it is docked so nothing scrolls under it.
- **One blur radius** (`--glass-blur-3`, 36 px). No per-component blur value.
- **Blurred surfaces stay small and transient**: a menu, a popover, a dialog, a toast. A
  full-window blurred layer other than a dialog's own surface is not allowed; a dialog dims the
  window with `--scrim`, which is a tint, not a blur. `[new]` `[M settings.html]`
- **The fallback order** when the budget fails: remove the blur from the offending surface (at
  95 % opacity the difference is small), then dock it. Never weaken contrast to keep a blur.
- **Where `backdrop-filter` is unsupported or unverified** (WebKitGTK), the plan's fallback is
  that `system` resolves to reduced transparency. This is not implemented: `appearance.ts`
  resolves `system` from `prefers-reduced-transparency`, `prefers-contrast: more` and forced
  colours only. It is added if the WebKitGTK check fails. `[P UIX/1 handoff]`
  `[C apps/desktop/src/settings/appearance.ts]`

## UI feature checklist

Paste into a brief or a pull-request description and tick each line, or write why it does not
apply.

```markdown
### UI checklist (docs/22)
- [ ] Reused `@imperium/ui` and the desktop primitives; any new component is justified, has a
      render test, follows its WAI-ARIA pattern and is listed in docs/07
- [ ] Tokens only: no raw colour, font size, radius, shadow, duration, opacity, blur or
      letter-spacing (`styleTokens.test.ts` passes); lengths are tokens or `calc(N * var(--px))`
      apart from the allowed raw forms; opacity only from `--opacity-*`, never to mute text
- [ ] Each surface is on a named tier (0 to 3) through a shared component or class; a new
      surface class is in `glass.css`; no `backdrop-filter` or `--glass-*` in feature CSS; nothing
      scrolls under tiers 0 to 2; no raised tint nested in a raised tint
- [ ] Selected rows: wash, bar and medium weight, with `--selected-hover` / `--selected-press`
      replacing the wash; links use `--link`
- [ ] Prose uses `--fs-prose` and code `--fs-code`; truncated text has a `Tooltip` with the
      full text
- [ ] New tokens or surface pairings are in `tokenContrast.test.ts`; text 4.5:1, edges, focus
      and icons 3:1
- [ ] One primary action per header, footer and view; secondary actions in a ⋯ menu
- [ ] Works at the column minimum (220 / 360 / 280), below 600 px, and at 200 % compact and
      75 % spacious (two screenshots attached); overflow goes to a menu by container query
- [ ] Empty, loading, error, offline and (if it asks for a decision) approval states are
      designed and shown in screenshots
- [ ] Disabled controls show a visible reason; no native `title`, `alert`, `confirm` or
      `<select>`
- [ ] Settings save at once and show *Saved*; a dialog editing one object has *Save* and
      *Cancel*; a destructive action is confirmed in an app dialog that names the thing; an
      unset value reads "Default: value"
- [ ] Keyboard only: reachable, operable, focus visible, focus returns after every overlay
- [ ] Every control has an accessible name; status is never colour alone; failures are
      `role="alert"`
- [ ] Targets at least 24 px, and 44 px under `(pointer: coarse)`; nothing is hover-only
- [ ] WCAG 2.2 by hand: focus never hidden under a sticky or floating surface; every drag has a
      click or keyboard way; hover content is dismissible, hoverable and persistent; nothing
      asked twice; code fields accept paste
- [ ] Reduced motion: nothing moves and nothing is lost; reduced transparency: no blur, no
      layout shift
- [ ] Copy: sentence case, British spelling, existing names (*Imperium Core*, *Allow* / *Deny*),
      verb buttons, errors say what to do next
- [ ] Lucide icons only, sized by token; icon-only buttons are `IconButton`
- [ ] Checked in dark, light and reduced transparency at 1440 × 900, 1024 × 700 and 560 × 800;
      screenshots attached
- [ ] A journey spec covers the feature (selecting by role and name), with the axe pass and the
      transparency check on its end state; no new entry in a known-failures list
- [ ] Any new or larger blurred surface has a frame-time measurement
- [ ] Phone and web: same tokens, components and words; touch layout considered or stated as
      out of scope
- [ ] docs/07 (or the owning document) describes the new behaviour
```

## Reviewer checks

What a critic can verify from the diff and the screenshots, without running the app.

From the diff:

1. No literal colour, font size, weight, radius, shadow, duration, `z-index`, opacity, blur or
   letter-spacing in CSS or an inline style outside the token file. Lengths: a token or
   `calc(N * var(--px))`, except `0`, a `1px` or `2px` border, divider, outline or bar,
   proportional units, and a breakpoint in a query; any `rem`, `em` or other `px` is a finding.
   No inline `style` that sets colour or size; no `opacity` on text.
2. No `backdrop-filter`, `-webkit-backdrop-filter` or `--glass-` outside `tokens.css` and
   `glass.css`. A new floating, raised or pane surface class appears in `glass.css` under its
   tier (which also puts it in `APP_GLASS`), and is not nested in a surface of the same tier.
3. No `window.alert`, `window.confirm`, `<select`, or `title=` carrying information.
4. No `outline: none` except on a script-focused container; no `:hover` rule that is the only way
   to reveal a control without a matching `:focus-visible` / `:focus-within` and coarse-pointer
   rule.
5. No `@media (forced-colors` outside `forced-colors.css`, `tokens.css` and `glass.css`; no
   `prefers-reduced-motion`, `data-transparency` or `prefers-reduced-transparency` branch in a
   component's own rules.
6. Every new `<button>` with only an icon is an `IconButton`; every input is inside a `Field` or
   has a label; every icon import is from `lucide-react`.
7. New markup that duplicates an existing component (a hand-built menu, dialog, badge, meter,
   toast, approval prompt, empty or loading placeholder) is a finding.
8. A selected row's hover, press and focus rules paint `--selected-hover` or `--selected-press`
   in place of `--accent-soft`, not `--state-*` over it; a link is `--link`; prose and code use
   `--fs-prose` and `--fs-code`; a rule that truncates text has a `Tooltip` at its call site.
9. A destructive action opens an app confirmation dialog that names the thing; a settings row
   saves on change and shows *Saved*; a dialog that edits one object has *Save* and *Cancel* and
   no *Apply*; an unset value reads "Default: value".
10. Anything draggable has a menu or keyboard alternative in the same change; a code or secret
    field does not block paste; a flow does not ask twice for the same value.
11. A new token has dark and light values (and a reduced value if translucent) and appears in
    `tokenContrast.test.ts`; a new shared component has a render test.
12. New tests select by role and accessible name, never by class; nothing was added to
    `KNOWN_GAPS`, `KNOWN_VIOLATIONS` or `KNOWN` to make a run pass.
13. Layout rules for a pane use container queries; width breakpoints are the documented ones
    (600 px, the column minimums).
14. New interface strings: sentence case, British spelling, the agreed names, verb buttons, no
    internal identifiers.
15. `tokens.css` changes to `--bg` also change `boot.css`, `settings/palettes.ts`, `main.rs` and
    `tauri.conf.json`; the mod token names are untouched.
16. The owning document (07, 15 or 06) is updated in the same pull request.

From the screenshots (dark, light, reduced transparency; three sizes; plus 200 % compact and
75 % spacious):

1. Each view has one visually primary (filled) action at most.
2. No text sits on the backdrop; no translucent surface has text or content showing through
   behind its own text.
3. Depth order is right: panes, then raised cards, then floating surfaces, each lighter than
   the last; shadows on raised and floating things only.
4. A selected row shows wash, bar and weight; a link is distinguishable from body text without
   hue from the accent.
5. Reduced transparency has the same layout as glass: same gutters, radii and positions.
6. At 560 × 800 the view is one column with nothing clipped, wrapped into several control rows,
   or overlapping.
7. The empty, loading, error and offline states are present in the set and each offers a next
   step in words.
8. A disabled control has its reason visible beside it.
9. Spacing sits on the 4 px grid and radii nest (inner never larger than outer); buttons and
   chips are pills.
10. The focus ring is visible in the keyboard-state screenshot against every surface it appears
    on, and the focused element is not covered by the composer, a toast or a sticky header.
11. At 200 % compact and 75 % spacious nothing is clipped or overlapping, and every target is
    still at least 24 px.
12. A tooltip or popover shown on hover or focus does not cover the control that opened it.

A reviewer who cannot verify a line from the diff and screenshots asks for the missing evidence
rather than passing it.

## Known differences between the plan and today's UI

Recorded on 2026-12-14 against the tree with UIX/1 and PH/2 merged, and updated with UIX/2. Each row closes in the named
stage; new work follows the rule above, not today's behaviour.

| Area | Today | Rule here | Closes in |
| --- | --- | --- | --- |
| Shapes | the button variants, chips, icon buttons, the segmented control and the meter are pills; surfaces a later stage restyles keep their old shapes | pills; the radius table | UIX/3 to UIX/6 (each surface) |
| Exit transitions | a dialog or sheet closed with Esc, its close button or its scrim fades out through a view transition; a menu, tooltip, toast, or a dialog closed by its own footer button still leaves at once ([07](07-desktop-ui.md#theming), Motion) | enter and exit | owner question (route every close through `viewTransition`, or leave the small ones abrupt) |
| Hover-revealed controls | a panel's ⋯ menu and a `.row-more` button rest at `--opacity-rest`; row ⋯ buttons in the rails and panels still use their own hover-only rules | rests at `--opacity-rest` | UIX/3 to UIX/5 (adopt `.row-more`) |
| Touch | the shared rules and the panel menu are keyed on `(pointer: coarse)`; `sidebar.css`, `models.css` and `panels.css` still key always-visible tools on `(hover: none)` | `(pointer: coarse)` | UIX/3, UIX/5 |
| Native dialogs and titles | no `window.alert` / `window.confirm` (`test/nativeUi.test.ts`); `title` attributes remain in the views listed in `apps/desktop/test/nativeTitles.known.json`, which may only shrink | none | UIX/3 to UIX/8, per that file |
| Names | the copy table (`COPY` in `packages/ui/src/copy.ts`) and the `ApprovalCard` say *Imperium Core* and *Allow* / *Deny*; other views still say *imperium-core*, *imperiumd* or *daemon*, and the served phone page says *Approve* / *Decline* ([15](15-mobile-and-remote.md)) | *Imperium Core*; *Allow* / *Deny* | UIX/3 to UIX/7 |
| Local InfoTip | the model configuration dialog has its own `InfoTip` (`models/ConfigParts.tsx`), and `modelConfig.css`'s `.info-tip-button` rule also reaches the shared one's button once that stylesheet loads | one `InfoTip` | UIX/6 |
| Local meter | the Resources panel draws its own meter (`ResourcesPanel.tsx`, `.meter` in `panels.css`); the shared one is `.ui-meter` so the two cannot collide | one `Meter` | UIX/5 |
| Approval prompt | the Approvals panel uses the redesigned `ApprovalCard`; the transcript's permission prompt is still a sentence with small buttons | one `ApprovalCard` | UIX/3, UIX/4 |
| Composer | a footer row of up to nine controls; a second composer for new sessions; a drawer (`.session-drawer`) between transcript and composer | one docked composer bar with chips; popovers | UIX/4 |
| Pane gutters | `--pane-gap` exists; the shell does not lay panes out with it yet | 8 px gutters | UIX/3 |
| Selected rows | the dialog navigation (Settings, the model and environment windows) draws wash, bar and weight with the selected layers; the rails' selected rows are the wash alone and keep it when hovered (`sidebar.css`) | wash, bar and weight; the selected layers replace the wash | UIX/3 (rails) |
| Tokens defined but unused | `--glass-shine` and `--radius-xl` are defined and read by no stylesheet; `--code-bg` is read only by the approval card's command well, and code blocks still paint `--surface-sunken` | each used as the rules above say | UIX/2 to UIX/4 |
| Blur cost coverage | measured on one discrete GPU in headless Edge ([07](07-desktop-ui.md#theming), Blur cost); not on an integrated GPU, and not on WebKitGTK, where it is also unverified that `backdrop-filter` renders | the budget holds on every supported web view | UIX/8, or the first Linux check |
| Phone app | the shared tokens and components are used, but `apps/phone/src/styles/` has its own rules for the shared components' classes, because `@imperium/ui` ships no component styles | component styles from the shared package | UIX/7 |
| Phone page palette | the served `phone.html` has its own amber palette | the shared values | UIX/7 |
| axe and WCAG 2.2 | `a11y.ts` runs the 2.0 and 2.1 tags | 2.2 AA; adding `wcag22aa` is a follow-up to UIX/0 | follow-up |

Three points where the plan's text differs from the tree, for whoever next edits the plan:
`--opacity-rest` is 75 %, not the 55 % of finding X7; it says `packages/ui` does not exist (it does, since PH/1b), and it says the command
palette's stylesheet should stay in the desktop app (PH/1b moved it; `@imperium/ui` exports
`styles/palette.css`).
