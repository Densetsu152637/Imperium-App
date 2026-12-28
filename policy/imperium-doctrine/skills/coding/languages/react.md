# Language guide: React (JSX and TSX)

Role: shared. Lane: core. Load when: writing or reviewing React components, hooks or other React code (`.jsx`, `.tsx`, or React in `.js` and `.ts`).

Load with: [typescript-javascript.md](typescript-javascript.md), which applies in full; this guide adds the React rules. Rules marked React 19 apply on React 19 and later.

## Paradigm

- The FP stance of the TypeScript and JavaScript guide applies: pure functions, immutable data, dependencies passed in, no module-level mutable state. Components and hooks are its edge, where React state and effects live.
- Function components and hooks only; a class component only for an error boundary, where the project has no error-boundary library.
- UI is a pure function of props, state and context. Render must be pure: no mutation of props, state or values created outside the render, and no I/O, subscriptions, timers or reads of the clock or randomness during render.
- Side effects live at the edges: event handlers for user actions, effects only for synchronising with external systems, and pure functions (reducers, async functions with injected dependencies) for everything else.
- Call hooks only at the top level of components and custom hooks, never in conditions, loops or after an early return. `use` is exempt: it may be called conditionally or in a loop, but not inside `try`/`catch`.
- Data flows down through props; changes flow up through callbacks or dispatched events.

## Conventions

- Naming: `PascalCase` components and their files (`UserCard.tsx`), `useX` hooks (`useUserSearch.ts`), `onX` for callback props and `handleX` for the handlers that implement them.
- One exported component per file, a named export matching the file name; small private subcomponents may share it.
- Type props on the parameter (`function UserCard({ user }: UserCardProps)`) with a `type` alias, not through `React.FC`, so generics and defaults stay plain.
- React 19: `ref` is a plain prop on function components, so new code does not use `forwardRef`; render `<Context value={v}>` as the provider instead of `<Context.Provider>`.
- Lint with `eslint-plugin-react-hooks` and `eslint-plugin-jsx-a11y` (see Tooling) on top of the TypeScript and JavaScript rule sets.

### Component design

- One responsibility per component: it renders one concept or coordinates one piece of state. Split when it mixes data loading with markup, holds unrelated state, or its JSX needs comments to separate regions.
- Presentational components take data and callbacks as props and do no I/O; a container component or custom hook owns loading and state and passes results down. A presentational component renders in a test with plain props.
- Composition over configuration: accept `children` or named slot props (`header`, `actions` typed `ReactNode`) instead of adding boolean props (`showHeader`, `withIcon`, `compact`) whose combinations go untested.
- Props are few and typed. Model variants as a discriminated union (`{ kind: 'link'; href: string } | { kind: 'button'; onClick: () => void }`) so invalid combinations fail to type-check. Pass values or IDs, not whole stores; never spread unknown objects onto DOM elements.
- Size follows the [maintainability limits](../maintainability.md#limits): a component file over 400 lines is split, over 800 is a review trigger; a component or hook body over 50 lines is split, over 100 is a review trigger. Long JSX is no exemption; extract subcomponents.
- A component never reaches into its parent or siblings through refs or global DOM queries.

### Reuse

- Custom hooks share behaviour (state, effects, subscriptions); components share markup. A hook returns data and callbacks, never JSX.
- Extract on the third use (rule of three), or sooner when two copies must change together; until then duplication is cheaper than the wrong abstraction.
- Build shared primitives (button, input, stack, dialog) once on design tokens and use them instead of restyling raw elements per feature.
- Generic components use type parameters (`function List<T>({ items, getKey, renderItem }: ListProps<T>)`), not `any` or casts.
- Do not add a prop, render prop or context to a shared component for one caller; compose or wrap it in that caller.

### Layout and styling

- Express arrangement through a few layout primitives, as components or classes (stack for vertical rhythm, cluster for wrapping inline groups, grid for two dimensions), not per-component margins.
- Spacing, colour, radius, type scale and breakpoints come from design tokens (CSS custom properties or the theme), never magic numbers.
- Let CSS do layout: flexbox, grid, `gap`, media queries and container queries (`@container`). Do not measure the window or elements in JS to set layout state; use `ResizeObserver` only when logic, not styling, depends on size.
- Co-locate and scope styles with the component (CSS Modules, the project's CSS-in-JS or utility classes); no global selectors into a component's internals. Stylesheets follow the [CSS guide](css.md).
- No inline `style` objects for static styles; use `style` only for runtime values (a drag offset, a progress width), preferably by setting a CSS custom property.

### State management

- Hold state as immutable data and update it with pure reducers `(state, event) => state` (`useReducer` or the project's store) over a discriminated union of events. A reducer does no I/O and reads no clock or randomness, so it is unit-tested without React.
- Write async work as pure async functions `(deps, input) => Promise<result>`: dependencies (HTTP client, clock, storage, ID source) are parameters and the input carries an `AbortSignal`. They return a `Result`, and the hook that called them dispatches success or failure events to the reducer. Never call a state setter from inside service modules or arbitrary async code.
- React 19 Actions fit this pattern: pass `useActionState` an action `(prevState, formData) => Promise<state>` that calls the injected async function and applies the pure reducer to its result; use `<form action>` for submission, `useFormStatus` for pending state in child controls, and `useOptimistic` for optimistic values.
- React 19 `use`: read context with `use(Context)` where a conditional read helps, and a promise with `use(promise)` inside a `<Suspense>` boundary only when the promise comes from a cache, loader or server component.
- Model status as one union (`idle`, `loading`, `error` with the error, `success` with the data) rather than separate `isLoading`, `error` and `data` fields that can contradict each other.
- Derive, do not store: compute filtered lists, totals and validity during render. Never mirror props into state or keep two states in sync with an effect.
- Colocate state in the lowest component that uses it; lift it to the nearest common parent only when siblings share it. Store IDs, not copies of objects.
- Use context for dependency injection (API clients, clock, feature flags) and rarely changing values (theme, locale, current user), not as a global store for frequently changing state.
- No module-level mutable singletons (caches, current user, in-flight maps): they leak across tests, server-rendered requests and users. Hold them in a provider or the store.
- Keep server state (remote data with caching, staleness and refetching) apart from UI state (open panels, drafts); manage the former with the project's server-state library (TanStack Query, SWR or framework loaders), not caches hand-rolled in components.

### Effects

- You might not need an effect: derived values are computed during render, user actions run in event handlers, state resets on an identity change through a `key`, and data needed on mount comes from the server-state library or loader where the project has one.
- Use an effect only to synchronise with a system outside React: a subscription, timer, browser API, non-React widget, or a request tied to what is on screen.
- Every effect that starts something stops it in its cleanup: abort in-flight requests, remove listeners, clear timers, unsubscribe. Effects must handle their background promises; ignore expected cleanup aborts and guard state updates from superseded requests, including updates in `finally`.
- Event handlers must handle awaited failures; use `void` in JSX only when the invoked handler handles its own rejection.
- Dependency arrays list every reactive value the effect reads. Keep `exhaustive-deps` as an error and fix a warning by moving code (into the effect, out of the component, into a handler, or non-reactive logic into `useEffectEvent` on React 19.2), never by omitting a dependency or disabling the rule.
- Effects must survive StrictMode's development remount (setup, cleanup, setup); if running twice breaks one, its cleanup is missing.
- Do not chain effects that set state to trigger other effects; compute the whole next state in one handler or reducer.

### Accessibility

- Semantic elements first: `<button>` for actions, `<a href>` for navigation, real lists, ordered headings and landmarks; never a clickable `<div>`.
- Every control has an accessible name: a `<label>` (ids from `useId`, never hard-coded), `aria-label` on icon-only buttons, `alt` on images (empty when decorative).
- Everything works by keyboard with a visible focus indicator and no positive `tabIndex`. Move focus deliberately: into an opened dialog, back to its trigger on close, to the main heading on route change.
- ARIA only fills gaps native elements leave; keep `aria-expanded`, `aria-selected` and `aria-invalid` in sync with state, and announce async results through a live region.
- Honour `prefers-reduced-motion`, and meet WCAG AA contrast (4.5:1 for text, 3:1 for large text and UI parts) through the tokens.

### Testing

- Unit-test reducers, validators and async functions as plain functions with fake dependencies (stub HTTP client, fixed clock); no React needed.
- Test components with Testing Library as a user perceives them: `getByRole` with an accessible name first, then label and text queries; `user-event` for interaction. Do not assert on state, hook internals, component instances or class names.
- Mock at the network boundary (MSW or an injected client), not the modules the component imports.
- Cover user journeys end to end with Playwright and role-based locators.
- No snapshot-only tests; a snapshot may supplement behavioural assertions on small, stable output.

## Safety

- Use `dangerouslySetInnerHTML` only with HTML passed through a sanitiser (DOMPurify) at the point of use; never with user, URL or API strings directly.
- URLs from data in `href`, `src` or `action`: parse with `new URL` and allow only expected schemes (`https:`, `http:`, `mailto:`); do not rely on React to block `javascript:` URLs.
- Keys are stable unique IDs from the data; never array indexes or random values for lists that reorder, insert or delete, because state and DOM attach to the wrong item.
- Stale closures: a handler or effect sees the values of the render that created it. Read the latest through a functional update (`setCount((c) => c + 1)`), the reducer, `useEffectEvent` (React 19.2) for logic called from effects, or a ref, never by dropping dependencies.
- Races: requests resolve out of order; abort the superseded one and drop responses that are no longer current.
- Leaks: every listener, interval, timeout, observer and subscription has a matching cleanup.
- An input stays controlled (`value` with `onChange`) or uncontrolled (`defaultValue` with a ref or form data) for its whole life; initialise controlled values to `''`, not `undefined`.
- Put error boundaries around each region that can fail independently (route, widget), with a recovery action. They do not catch errors in event handlers or async code; handle those explicitly.
- Suspense: place each `<Suspense>` boundary where its fallback makes sense; never create a promise during render without caching it, since a new promise each render suspends forever; use a transition for navigation that should keep the old UI instead of flashing a fallback.
- Never mutate state or props in place (`state.items.push(x)`): React skips the re-render and memoised children go stale.
- Everything in the client bundle is public; never put secrets in client-exposed environment variables.

## Performance

- Measure first with the React DevTools Profiler (or `<Profiler>`); optimise only components measured as slow or re-rendering needlessly.
- Prefer `memo`, `useMemo` and `useCallback` only where a measurement shows the saving or a stable reference is required (a memoised child's prop, an effect dependency), because each adds comparison cost and code. Where the project uses React Compiler, let it memoise.
- Prefer constants and pure helpers defined outside the component, and primitive props, over new objects, arrays and functions each render, because memoised children compare by reference.
- Prefer moving state down or passing JSX as `children` over memoising, because unchanged child elements skip re-rendering.
- Prefer contexts split by change rate (state apart from dispatch) or a selector-based store over one large context, because every consumer re-renders when the value changes.
- Prefer list virtualisation (TanStack Virtual, react-window) beyond a few hundred rows over rendering every row.
- Prefer `lazy()` with `Suspense` for routes and heavy panels over one up-front bundle.
- Prefer `useTransition` and `useDeferredValue` for expensive updates driven by input over blocking renders, because typing stays responsive.
- Prefer passing a row ID and one stable handler over inline object literals and closures per row in hot lists, because per-row allocation defeats memoised rows.

## Workloads

- Forms: field values in one reducer, the project's form library or React 19 Actions; validation as pure functions `(values) => errors` shared with the server; errors shown on blur or submit and linked with `aria-describedby`; double submit blocked by the status union.
- Data fetching: the hook creates an `AbortController`, calls the pure async function, dispatches `started`, `succeeded` or `failed` events carrying a request ID that the reducer checks, and aborts on cleanup; prefer the project's server-state library, which does this.
- Long lists: virtualise, key rows by ID, memoise rows with primitive props, and paginate by cursor.
- Modals: `<dialog>` with `showModal()` or the project's accessible dialog primitive; trap focus, close on Escape, make the background inert, and return focus to the trigger.
- Optimistic updates: dispatch an optimistic event, run the async function, then dispatch a confirm or a rollback event that carries the prior value so the reducer reverts exactly; `useOptimistic` on React 19.
- Real-time streams: subscribe in an effect (WebSocket, server-sent events, external store), dispatch each message to the reducer, batch high-frequency messages per animation frame, and unsubscribe in cleanup; `useSyncExternalStore` for reading external stores.

## Tooling

- `eslint .` with `eslint-plugin-react-hooks` (`rules-of-hooks` and `exhaustive-deps` as errors) and `eslint-plugin-jsx-a11y` recommended
- `tsc --noEmit` with `strict: true` and `"jsx": "react-jsx"`
- Vitest or Jest with `@testing-library/react`, `@testing-library/user-event` and jsdom; `jest-axe` or `vitest-axe` for automated accessibility checks
- `playwright test` against a production build, with traces kept on failure and `@axe-core/playwright` where the project checks accessibility
- React DevTools Profiler for render cost; Lighthouse and a bundle analyser for web vitals and size budgets
- CI runs lint, type check, and unit and component tests on every pull request, then Playwright journeys on the built app
