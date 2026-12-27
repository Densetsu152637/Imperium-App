# UI design

Role: shared. Lane: core. Load when: designing, building or reviewing a user interface (an application, website, component or theme), including its visual review and changes to its browser build configuration.

Host-neutral defaults for any app or website. A project's own design system, tokens and UI document take precedence; this guide fills gaps and gives a review checklist. Journeys for every UI change are written under [user journeys](../user-journeys/SKILL.md); behavioral journey checks are in [browser verification](../browser-verification/SKILL.md); visual inspection of screenshots follows [media analysis](../media-analysis/SKILL.md).

## Web implementation

For client framework, browser build configuration, server rendering, shareable URL or public indexability changes, load the applicable [web implementation checks](web-implementation.md#select-the-applicable-checks). Follow the separate journey and rendered review for any affected user-facing behavior.

## Principles, ranked

When two rules conflict, the higher one wins.

1. **Usable by everyone, provably.** Contrast, keyboard use, accessible names and target sizes are checked in every theme and mode; a look that cannot be shown accessible does not ship.
2. **One system.** One set of tokens, one component per job, one name per thing. A second way to draw something that already exists is a defect.
3. **Content first, chrome quiet.** A view shows its content and at most one primary action; secondary actions are one step away, never removed.
4. **State is always visible, and never by colour alone.** Every state the user can be in has a designed look with words.
5. **Cheap to draw.** No effect that costs frames during the app's main work; remove a costly effect before weakening anything above.

## Hierarchy and type

- Use a small fixed type scale: about five or six sizes (for example caption, secondary, body, reading body, section title, headline), two or three weights and matching line heights. No size outside the scale, and no text below its smallest step.
- Hierarchy comes from size, weight and spacing, in that order; colour and opacity are not hierarchy. Do not mute text with opacity: it breaks computed contrast; use a muted text token.
- Cap prose at a readable measure (about 60 to 80 characters); code, tables and diffs may use the full width.
- Truncate with an ellipsis only where the full text stays reachable (a tooltip, an expand control); never truncate the only copy of an error, command or path the user must act on.

## Colour, tokens and contrast

- Every colour, size, radius, shadow, duration, layer and opacity comes from a named token used for its role (text, muted text, border, control edge, danger, success, warning, link), never a literal outside the token file.
- Contrast floors (WCAG 2.2 AA): text 4.5:1 (3:1 for large text); focus indicators, control edges and meaningful icons 3:1. They hold in light and dark modes, for every selectable accent or palette, on every surface, and in hover, pressed and selected states. Automate the check over token pairs where the stack allows.
- Light and dark modes: both are designed, not derived by inverting. Every new token gets both values, and the default follows the system preference.
- Forced colours (Windows high contrast) and increased-contrast preferences: states stay distinguishable using system colours (a border or outline where the normal look relies on a background tint), and translucency or blur becomes opaque. Keep these overrides in one shared place, not in each component.
- Status is never colour alone: a badge or notice carries words or an icon with a text label; a link is distinguishable from body text without relying on hue.

## States

Every view that loads or lists data designs each state that can occur; a missing state is a defect, not polish.

- **Hover and pressed:** a consistent state layer from tokens; never the only way to reveal a control (pair it with focus and coarse-pointer visibility).
- **Focus:** a visible focus indicator on every interactive element, meeting the 3:1 floor against every surface it appears on, and never fully hidden by a sticky header, toast or other floating surface.
- **Disabled:** shows its reason as visible text beside the control or as helper text, not only in a tooltip.
- **Error:** shown where it happened (on the field, in the view, or a toast for an action with no place of its own), says what failed and offers the next step (retry, fix the input, open settings). Never only in the console, never a native browser dialog, and announced to assistive technology.
- **Loading:** keep the frame (header, toolbar) drawn; show an indicator only after a short delay (about 300 ms) so fast loads do not flash; reserve space so arriving content does not move the layout.
- **Empty:** one sentence saying what belongs here and an action that does the next step, not prose telling the user where to click.
- **Offline or waiting:** views keep their last content rather than blanking; an action attempted while offline fails visibly, never silently.
- **Destructive:** confirmed in an in-app dialog that names the thing; never the view's primary action.

## Density and spacing

- Spacing uses one scale on a fixed grid (for example 4 or 8 px steps); no gap or padding off the scale. Radii nest: an inner radius is never larger than its container's.
- Offer density only through the scale (for example compact, comfortable, spacious), so every view stays consistent at each density and at UI scaling.
- Targets are at least 24 by 24 CSS px on a fine pointer and about 44 px on touch.
- Adapt to the container, not only the window: when controls do not fit, move them into an overflow menu rather than wrapping a control row or shrinking text. Define the narrowest supported width and test at it; no two-way scrolling there except in code, tables and diffs.

## Motion

- Use a few duration and easing tokens (for example fast for hover and colour, base for menus and panels, slow for dialogs entering), all well under half a second except looping progress indicators.
- Motion explains a change (where a panel came from); it never delays input and never carries information that is lost if it does not play.
- Animate opacity and transform; avoid animating layout properties, blur radii or the size of large surfaces.
- Reduced motion (the system preference or an in-app setting): no animation, transition or smooth scrolling; elements settle in their final state at once. Implement it once globally, not per component.
- For an existing transition, close and reopen during exit and check that a stale completion cannot hide the reopened control or move its focus. Navigate away during a sequence and check that a removed route has no pending animation callbacks. Apply the overlay's focus contract at the logical state change. Exercise drag cancellation and the same action through its keyboard alternative. Capture the final state and record any abandoned callback or focus target before repairing the cleanup.

## Keyboard and screen readers

- Everything works by keyboard alone in a logical order, with no traps; overlays move focus in, trap it while open, close on Escape and return focus to where the user was.
- Every control has an accessible name; an icon-only button has a label. Use native elements or the matching WAI-ARIA pattern, not generic elements with click handlers.
- Live content uses the right roles: failures as alerts, progress and success as status.
- Anything done by dragging also has a single-pointer or keyboard alternative. Content shown on hover or focus can be dismissed with Escape, stays while hovered, and does not cover the control that opened it.
- Code and secret fields accept paste and password managers; a flow does not ask twice for what the user already gave.
- No information carried only by hover, a `title` attribute or colour.

## Consistency and layout stability

- Before writing a control, look for the project's existing component and reuse it; extend it rather than building a parallel one. Add a component only when the same markup would otherwise exist twice or an interaction needs a pattern none implements.
- Components accept layout hooks only (position, spacing), not colour or size overrides.
- No layout jank: reserve space for images, async content, scrollbars and late-loading fonts; state changes (hover, selection, loading to loaded) do not shift surrounding layout.
- Copy: one name per thing across the product, verb labels on buttons, sentence case unless the project's style says otherwise, no internal identifiers in user-facing text. Localized strings follow [coding conventions](conventions.md#user-facing-text).
- For a scoped design-system audit, inventory the affected token names, primitives, variants and consuming views before proposing changes. Record each literal or competing token with its file and line and the rendered state where it diverges. Compare a small preview using the proposed primitive in both affected variants. Keep a legitimate variant when it serves a distinct role.

## Review with real screenshots

A UI change is reviewed from actual rendered screenshots, not from the diff alone.

- Capture each changed view in every state it can show (default, hover or focus, disabled, error, loading, empty), in light and dark modes, with reduced motion and forced colours or high contrast where supported, at the narrowest supported width and a wide one, and at the largest supported text or UI scale.
- From the diff, check: no literal colours or sizes outside tokens, no duplicated component, no focus outline removed without a replacement, no per-component reduced-motion or forced-colours branch, new tokens have both mode values and contrast coverage, tests select by role and accessible name.
- From the screenshots, check: one primary action per view, readable contrast on every surface, visible focus, disabled reasons and error next steps present, nothing clipped, overlapping or shifted at the narrowest width and largest scale.
- Run an automated accessibility scan on each reviewed view, then the keyboard-only journey; a clean scan alone does not establish accessibility (procedure in [browser verification](../browser-verification/SKILL.md#ux-review)).
- A reviewer who cannot verify a line from the screenshots and diff asks for the missing evidence instead of passing it.
- For owner-supplied reference captures, group evidence by page, viewport and state. For a Vue implementation, map repeated regions to the project's existing components, variants and tokens. Record unresolved matches and compare the built views against the references under matching conditions.
- For component preview feedback, record the preview revision, requested change, viewport and affected state. Apply in-scope changes through the implementer's usual source edits and compare the resulting build with the annotated preview. If feedback combines mixed source revisions, recapture the affected states before attributing differences. The independent review uses the canonical diff and current rendered evidence.
