# Web implementation

Role: shared. Lane: core. Load when: implementing or reviewing a web rendering boundary, client framework integration, browser build configuration, shareable route state or public-page indexability.

Use with [UI design](ui-design.md), the relevant [language guide](languages/README.md) and the project's installed framework and scripts.

## Select the applicable checks

Start implementation and review at the affected routes or the frontend that consumes the changed browser build configuration. Record the relevant entry and configuration files, installed framework versions from the manifest and lockfile, the revision, and the active router and render mode where relevant. Inspect project configuration when a route can opt out of the application default.

- A plain React SPA that changes a component ref uses [React refs](#react-refs) and skips the Next.js checks.
- A Next.js 16 Pages Router development toolchain change uses the [Next.js development bundler](#nextjs-development-bundler) check and skips the Server Component checks. For a changed App Router boundary, use [Next.js server and client boundaries](#nextjs-server-and-client-boundaries).
- A Vite frontend change to `envPrefix` or `define` uses [Vite public configuration](#vite-public-configuration) even when the component code is unchanged. Unrelated backend configuration stays with its configuration owner.
- A private route skips public indexability. Use [server render and hydration evidence](#server-render-and-hydration-evidence) where server markup is hydrated.

For review, record the source locator and the observed or missing evidence separately. Use the project's own checks under [CI-first validation](../ci-and-hardware/SKILL.md#ci-first-checks) and keep running an actual journey under [browser verification](../browser-verification/SKILL.md#journey-verification) as a separate check. An analyzer can identify an import boundary problem. Loading, error recovery and hydration need the built route or its existing hosted behavior test. Keep evidence for each checked route and revision.

## React refs

Keep mutable ref reads and writes out of ordinary render, apart from deterministic one-time initialization. A component that reads `inputRef.current` during render to decide its visible label can show stale text because changes to a ref do not schedule a render. Put render inputs in props or state and move the DOM read to the event or effect that needs it.

Expose a small `useImperativeHandle` interface only when props cannot express the operation, such as a parent requesting focus after a failed submission. Verify that the keyboard focus moves to the intended field and that the parent depends only on the exposed focus method. Follow the [React guide](languages/react.md#conventions) for the installed version's ref interface.

## Next.js server and client boundaries

- Confirm the changed route uses the App Router before applying its Server Component model. Follow the import graph from each `'use client'` entry and keep server-only reads, SDKs and credentials out of it. Keep request I/O in the appropriate server boundary and browser APIs, event handlers and interaction state in the smallest client subtree that needs them. A Client Component can still contribute to the initial server HTML.
- Review each server-to-client prop against the installed React version's supported serialization contract. Pass the fields the browser needs, such as an order ID and amount. An ordinary callback or database client instance fails that boundary. Compose server-rendered content as `children` in a client-owned slot from the server parent. For example, a Server Component can pass an order summary into a client expander without the expander importing the summary's data module.
- If a Client Component imports a server-only module, follow the transitive import path and move the read or rendering back to the server boundary. Verify the corrected graph with the framework build, then check the loading, open and failure states of the expander in the built route.
- For a measured slow route, compare a request trace with its actual data dependencies. When independent requests are sequential, start them together in the server layer and recheck the trace. Review which route imports cross into the client graph and compare client bundle output before and after moving work. Follow the project's [performance checks](languages/react.md#performance).

## Next.js development bundler

For Next.js 16 and later, prefer Turbopack for development within the authorized change scope. Keep webpack when a required plugin or incompatibility depends on it. This applies to the App Router and Pages Router. Confirm the installed version and actual script or configuration. For example, before switching a Pages Router development script that invokes webpack explicitly, check whether it relies on a webpack-only plugin. Validate the affected development route and production output using the project check paths.

## Vue and Nuxt

- Follow the project's Vue component conventions. In an SFC using Composition API, keep computed getters pure. When extracting reactive props or store state, use an appropriate live ref or getter. Vue before 3.5 does not make destructured `defineProps` bindings reactive by default. In Vue 3.5 and later, the compiler's transformation is scoped to references in the same `<script setup>` block. Pass a getter, such as `() => topic`, when the consumer must track the binding.
- For a composable that accepts a value, ref or getter, normalize it in the computed or watch source that tracks it (for example with version-supported `toValue`). Release subscriptions on scope disposal and abort or disregard superseded requests. Give a typed injection key a contract for read-only state and explicit mutations. Keep component-local state local, share cross-component application state in the project's Pinia store where appropriate, and derive URL-backed state from the route. Change a reactive filter, then open a second route using the same component. A frozen list reveals a lost reactive input. A result from the abandoned route reveals missing cancellation or stale-result protection.
- For Nuxt, check the locked version, directory overrides, actual auto-import locations and generated types before moving an auto-import or relying on a compiler macro. Review the boundary between private `runtimeConfig` and the values explicitly exposed through `runtimeConfig.public`. Build-time values must match the project's deployment contract.
- For data needed on the first render, use the project-supported `useAsyncData` or `useFetch` path that supplies the hydration payload. Use `$fetch` directly for an explicit client action or inside a managed fetch handler. Key data by the actual route inputs and scope shared state to the request through the framework. When a second request renders data from the first request, inspect mutable module state, fetch keys and route cache rules. Verify cached and uncached behavior only when route caching is configured. For a lazy interaction, verify that its code loads on demand and its pending or failure state remains usable.
- Review templates that render external content at the relevant sink, including `v-html`. Use an approved sanitizer for intentionally rendered HTML and check the result for the project's accessibility expectations. Use the configured Vue type check, such as `vue-tsc --noEmit`, or the project's Nuxt typecheck script with its generated configuration. Follow its authorized check path.

## Angular

- Read the locked `@angular/core` and `@angular/cli` versions, the workspace configuration, and the nearest component and route precedents. Use the supported standalone or NgModule convention. Follow the project's signal or Observable data flow and change-detection strategy. Choose the established forms API for that version and feature. Confirm related CLI commands with an approved compatible CLI and the workspace scripts.
- Give every subscription and timer an owner. Use template-managed subscriptions for view-only streams, and a supported lifetime tool such as `takeUntilDestroyed` for subscriptions scoped to a component or injected service. A root service lives beyond a routed view, so route-specific work needs that route's lifetime or explicit cancellation. With SSR, guard browser-only APIs and initialize request data at the server boundary.
- In the configured behavior test, verify an invalid form explains its error, then a valid submission sends the expected value once. Drive a route parameter update, navigate away and check that a stale emission cannot update the abandoned view. If it does, trace the subscription owner or route reuse behavior before changing the rendering strategy. Check server markup and hydration where the route uses them, and use the configured hosted build after Angular edits or generation, subject to the existing [check authorization](../ci-and-hardware/SKILL.md#ci-first-checks).

## Server render and hydration evidence

Pick an affected server-rendered route with stable seeded data. Capture the server response and its visible content, then hard-reload it in the built app. Compare the first client view with what the server sent, record hydration warnings and count initial data requests in the network trace. Repeat with a second route or identity in separate request contexts when checking a shared store or cache. Then interact and verify the view updates. For existing SSR animation, start from coherent visible markup and check initial state before and after hydration with motion enabled and reduced.

These illustrative observations compare two topics and show two distinct failures. The first row is a consistent initial view. A repeat fetch in the second row accompanies a mismatched heading. The third row indicates data from the other request.

```json
[
  {"route": "/topics/maps", "serverHeading": "Maps", "firstClientHeading": "Maps", "initialFetches": 1},
  {"route": "/topics/maps", "serverHeading": "Maps", "firstClientHeading": "All topics", "initialFetches": 2},
  {"route": "/topics/weather", "serverHeading": "Maps", "firstClientHeading": "Maps", "initialFetches": 1}
]
```

Count server and client fetches at the relevant boundary, accounting for caching and intentional revalidation. Trace a discrepancy through the serialized data, request-scoped store and client initialization. Check browser-only inputs such as viewport, locale or time when the server output and first client render differ.

## Shareable URL state

When filters, sorting or pagination are meant to be shared, parse and validate query values at the route boundary and use the selected router to update the URL. Keep transient input drafts local. Define which changes create a history entry, such as committing a filter, and when to replace it, such as normalizing an invalid value. Use the same input rules for navigation, reload and direct entry.

In a read-only catalogue journey, open the first URL, go to page two and copy that URL into a fresh view. Verify the supported filter, sort and page controls match the visible results after each action. Use Back and Forward in the original view, and check refresh and a direct invalid query. The second URL preserves the filter and sort. The third drops an active filter and should produce a mismatch with the intended view.

```text
/catalogue?topic=maps&sort=title&page=1
/catalogue?topic=maps&sort=title&page=2
/catalogue?sort=title&page=2
```

If the URL opens a different view, check the parser and query construction together before blaming the data service. Record the failing URL and actual controls and results in the [journey](../user-journeys/SKILL.md#writing-a-journey).

## Public indexability

1. Confirm which public page templates should be indexable and which deployed environment is in scope. Sample their canonical entry URLs and affected variants. Use an authorized response capture or an approved read-only check for that deployment. Preserve the HTTP status, redirect target, response headers and initial HTML, and inspect the rendered head where client code can change it.
2. Compare the effective `robots.txt` rule for the relevant crawler and path with meta robots and `X-Robots-Tag` directives on the page. A robots crawl block may prevent a crawler reading a page-level indexing directive. For intended indexable pages, check that the final response is successful and crawlable and does not carry `noindex`. Check the canonical host and URL against the final destination and verify sitemap entries use the intended canonical URLs. Sitemap inclusion and a canonical declaration alone do not establish eligibility.
3. Where structured data is used, parse the rendered JSON-LD, run the project's approved schema or feature validator and compare the fields with visible page facts. Valid JSON alone misses incorrect claims such as an availability value that conflicts with the page. Record the affected templates and representative URLs. Fix template-wide crawl or indexing blocks before isolated metadata faults, then repeat the same capture. Report eligibility based on the checked signals. Actual indexing needs separate evidence from the target search service.

Illustrative response metadata for the same public page. The second response still advertises its canonical URL but carries an indexing block.

```json
{
  "route": "https://catalogue.example/guides/maps",
  "sitemap": ["https://catalogue.example/guides/maps"],
  "eligible": {"status": 200, "headers": {"Link": "<https://catalogue.example/guides/maps>; rel=\"canonical\""}},
  "blocked": {"status": 200, "headers": {"Link": "<https://catalogue.example/guides/maps>; rel=\"canonical\"", "X-Robots-Tag": "noindex"}}
}
```

## Vite public configuration

Use the existing [configuration boundary](../environment-configuration/SKILL.md#secret-handling). For a changed Vite frontend, inspect the project's env prefix and mode, `define` replacements and which values reach `import.meta.env` in browser code. Check the development route and the production artifact, including source maps if shipped, with an inert test value. A public origin can reach browser code. If a private-mode sentinel also appears in the emitted output, trace the config or replacement that exposed it and rerun the production check using only inert values.
