# Language guide: TypeScript and JavaScript

Role: shared. Lane: core. Load when: writing or reviewing TypeScript or JavaScript code in any runtime or framework; framework guides add to it. For affected Angular and ArkTS build inputs, see [hosted check selection](#affected-angular-and-arkts-checks).

## Paradigm

FP is the default paradigm, per the [language defaults](../conventions.md#language-defaults) and the [functional rules for TypeScript and JavaScript](../patterns/functional.md#typescript). New code follows these rules; a deviation needs a stated reason.

- The default unit is a pure function: data in, data out, no hidden state, no `this`. Build behaviour by composing small functions.
- Immutability by default: `const`, `readonly` properties and `ReadonlyArray`; never mutate inputs in place. Update with spread or `structuredClone`, and use `toSorted`, `toReversed`, `toSpliced` and `with` over `sort`, `reverse`, `splice` and index assignment. `let` only for a local accumulator where the pure form is clearly worse.
- Expressions over statements: `map`, `filter`, `reduce` and `flatMap` over loops for transformations; a loop is fine on a measured hot path or for early exit. Choose values with ternaries or a `switch` in a helper that returns per case and ends with a `never` check.
- No module-level mutable state or singletons. Pass dependencies (I/O, clock, randomness, config) as parameters or a deps object, keeping I/O at the edges so the core is testable without mocking globals.
- Use typed results for ordinary synchronous failures. Compose result values with `map`, `flatMap`, `andThen` and `match`, and do not chain catches to compose result values. TypeScript async services and synchronous assertion helpers follow the [failure contracts](#failure-contracts). JavaScript-only fallible APIs must convert dependency exceptions and rejections to result values at the boundary.
- Use classes only where a framework or API requires one, for typed boundary errors, or for an encapsulated resource lifecycle (a connection, a pool), and keep grouped functions in modules.
- In a host whose loader refuses `$` unless it is passed a named function declaration, as hooks modules of some hosts do, dispatch stays a `switch` of one-line delegations to named function declarations ([hosted-loader exception](../design.md#hosted-loader-exception)).

## Conventions

- Naming: `camelCase` values and functions, `PascalCase` types and classes, `UPPER_CASE` for true constants; kebab-case file names unless the project uses another scheme.
- Format with Prettier (or Biome); lint with ESLint flat config (`eslint.config.js`) using `@eslint/js` recommended and typescript-eslint `strictTypeChecked` plus `stylisticTypeChecked`; add the framework's lint plugin where one is used (such as `eslint-plugin-vue` or `eslint-plugin-svelte`).
- TypeScript: `strict: true`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes` where the codebase allows; `unknown` at boundaries with runtime validation (Zod, Valibot or the project's validator); `satisfies` to check a literal against a type without widening it.
- Types: prefer type aliases and interfaces that describe data over classes; derive related types (`Pick`, `Omit`, mapped types, `typeof` a const) instead of restating them; brand primitive IDs (`string & { readonly __brand: 'UserId' }`) where mixing them up would be a defect.
- Errors: follow the [failure contracts](#failure-contracts) at TypeScript boundaries. Use the project's existing result type or a discriminated union for result-based APIs. Narrow unknown values from `catch`, handle every promise (`no-floating-promises`), and use `try`/`finally` or `using` for cleanup.
- Modules: ES modules, named exports, no circular imports; keep side effects out of module top level.
- JavaScript without TypeScript: JSDoc types checked with `// @ts-check` or `checkJs` where possible.

### Failure contracts

A TypeScript async service must catch and narrow an unknown dependency failure and throw the documented exception type. Preserve the original cause and any cancellation contract. A `Promise<T>` type describes the successful value. Document the rejected type and test how callers distinguish it. Synchronous parsers and ordinary validation APIs keep the project's typed result. Ordinary synchronous result APIs must wrap third-party throws at the boundary, for example with `tryCatch(() => ...)`. A dedicated synchronous `asserts` helper may throw on invalid input and must use the documented error type.

```typescript
export class ReportLoadError extends Error {}
export class InvalidReportId extends Error {}

export function assertReportId(value: unknown): asserts value is string {
  if (typeof value !== 'string' || value.length === 0) {
    throw new InvalidReportId('Expected a nonempty report ID');
  }
}

/** @throws {ReportLoadError} If the report cannot be loaded. */
export async function loadReport(
  id: string,
  readReport: (id: string) => Promise<string>,
): Promise<string> {
  try {
    return await readReport(id);
  } catch (failure: unknown) {
    if (failure instanceof ReportLoadError) {
      throw failure;
    }
    throw new ReportLoadError('Unable to load report', { cause: failure });
  }
}
```

Verify successful loading, an already typed failure, an unknown dependency rejection and both valid and invalid assertion inputs. Check that callers awaiting a changed service handle the documented rejection. Existing callers that branch on a result still need their current contract until the service and those callers migrate together.

## Safety

- Never pass untrusted strings to `eval`, `new Function` or HTML sinks such as `innerHTML`; use text APIs or a sanitiser.
- Use `===`; beware `typeof null === 'object'`, `NaN`, and falsy `0` and `''` with `||` (use `??`).
- Prototype pollution: never merge untrusted objects into plain objects with recursive assign; use `Map` or `Object.create(null)` for dictionaries keyed by input.
- Use `structuredClone` rather than `JSON.parse(JSON.stringify(x))` when a deep copy is needed, for correctness (it keeps `Date`, `Map`, `Set` and cycles), not speed.
- Numbers above `Number.MAX_SAFE_INTEGER` lose precision; use `BigInt` or strings for 64-bit IDs.
- Node.js: validate paths against traversal, never pass untrusted input to `child_process.exec` (use `execFile` with arguments), pin and audit dependencies.
- Async: cancel in-flight work with `AbortController` and guard against stale responses ([errors and asynchronous work](../conventions.md#errors-and-asynchronous-work)); give every network call a deadline (`AbortSignal.timeout`, combined with a caller's signal through `AbortSignal.any`).
- `Promise.all` rejects on the first failure and leaves the rest running; pass them a shared signal to stop them, or use `Promise.allSettled` when every outcome matters.

## Performance

- Prefer `Map` and `Set` over arrays for repeated lookups (O(1) vs O(n) `includes` or `find`).
- Prefer `Promise.all` (or a bounded pool) for independent async calls over sequential `await` in a loop, because the waits overlap.
- Prefer one pass (`for...of` or `reduce`) over chained `filter().map().slice()` on large arrays in hot paths, because each step allocates an intermediate array.
- Prefer stable object shapes (initialise all properties in the constructor or literal, same order) over adding or deleting properties later, because engines optimise monomorphic shapes.
- Prefer typed arrays (`Float64Array`, `Uint8Array`) for large numeric data, because they are contiguous and unboxed.
- Prefer streaming (Node streams, `ReadableStream`, `for await`) over buffering whole files or responses.
- Prefer `array.join` or template literals over repeated `+=` on very large strings only where measured; modern engines handle moderate concatenation well.
- Prefer worker threads or Web Workers for CPU-heavy work, because the event loop is single-threaded.
- Prefer dynamic `import()` for rarely used code over loading it up front; prefer tree-shakeable ES module imports over whole-library imports.
- Prefer structural sharing (copying only the changed path) over deep copies of large state, because deep copies cost time proportional to the whole object.

## Workloads

- Browser frontends: split code by route and lazy-load heavy modules and below-the-fold images; virtualise long lists; enforce bundle-size budgets in CI.
- Node.js servers: reuse HTTP agents and database pools; never use synchronous `fs` calls in request paths; stream large bodies; move CPU work to `worker_threads`.
- Data transformation: stream JSON Lines or CSV with streaming parsers; batch database writes.
- CLIs: minimise top-level imports for fast startup; bundle with esbuild for distribution.
- Libraries: ship ES modules with type declarations, mark `sideEffects: false` in `package.json` when true, and keep runtime dependencies few.

## Tooling

- `prettier --check .` (or `biome check`)
- `eslint .` with type-aware rules, `prefer-const` and `no-throw-literal`, plus `eslint-plugin-functional` (`no-throw-statements`, `no-let`, `immutable-data`, `no-this-expressions`, `prefer-readonly-type` or its successor `prefer-immutable-types`), tuned per project. Configure `no-throw-statements` to permit documented TypeScript async service exceptions using the tool version's async allowance (`allowToRejectPromises` or `allowInAsyncFunctions` where available), and scope a rule override to dedicated synchronous assertion helpers. Exempt framework-required mutation such as ref writes through the rule's ignore patterns (for example `.current`), and framework-required or lifecycle classes from `no-this-expressions` per file or with an inline justification
- `tsc --noEmit` for type checking
- Test runner: Vitest, Jest or `node --test`
- `npm audit` (or the package manager's audit) for dependencies
- Profiling: Chrome DevTools Performance panel, `node --cpu-prof`
- Browser frontends: Lighthouse (or Lighthouse CI) and the `web-vitals` library for Core Web Vitals; a bundle analyser for size budgets

### Affected Angular and ArkTS checks

Use this procedure for Angular workspace edits and ArkTS build inputs. Follow [affected-only PR jobs](../../github-actions/ci-speed.md#affected-only-pr-jobs), including the full train run.

1. Apply the CI owner's broad-impact rule for shared build files, lockfiles, toolchain pins and workflow edits. For ordinary project or module inputs, resolve paths from the owning workspace and follow declared reverse dependencies. Account for the old path on a rename or removal.
2. For Angular, use the project `root` and `sourceRoot` from `angular.json`. Map component source, inline and external templates, and project dependency declarations to their affected projects. Inspect the hosted job's path conditions, target matrix and command. Include configured template lint when applicable and select an Angular template type-check or build for each consumer. Plain `tsc --noEmit` lacks Angular template checking.
3. For ArkTS, map `.ets` source, `module.json5` and other build manifests, resources, and module dependency declarations such as `oh-package.json5` to the declared module and affected products. Apply the broad-impact rule to `oh-package-lock.json5`. Confirm each product's configured compilation and manifest validation, path conditions and target matrix on a supported SDK and runner.
4. Record the changed path, owner and affected consumers. For the same revision, record the hosted job, target and result. Record an affected target as unverified if the job is missing, its filter excludes the path, the target is omitted or skipped, the runner is unsupported, or the only evidence is from an older revision. Report the missing coverage to the workflow owner.

These examples summarize declarations from two sample workspaces and their hosted jobs. Read the actual workspace files and workflow when applying the procedure.

**Angular.** The job compiles the `storefront` templates with AOT and strict template checks enabled. The `cards` template edit affects both consumers. The job filter admits `card.html` and the library's dependency declaration. A binding to an unknown component property should fail the template compiler at that binding. The `staff` target is affected and unverified because it is absent from the matrix.

```json
{
  "workspace": "packages/web",
  "projects": {
    "cards": { "sourceRoot": "projects/cards/src", "dependencyFile": "projects/cards/package.json" },
    "storefront": { "dependsOn": ["cards"] },
    "staff": { "dependsOn": ["cards"] }
  },
  "job": {
    "name": "storefront-template-build",
    "pathPrefixes": ["packages/web/projects/cards/src/", "packages/web/projects/cards/package.json"],
    "targets": ["storefront"],
    "command": "ng build storefront --configuration ci",
    "aot": true,
    "strictTemplates": true
  }
}
```

**ArkTS.** The `library` resource edit reaches `reader-release-assemble` for `reader`. The configured job explicitly checks module manifests before it assembles that product. A missing resource reference should fail assembly. If `library`'s `module.json5` is the only edit, `reader` is still affected, but the filter excludes the manifest path and the job supplies no evidence for it. An invalid module declaration should fail the configured validator once the workflow owner fixes the coverage gap. A workspace lockfile edit affects both `reader` and `samples` even though they have no dependency on each other. The fixture has no job for `samples`, so it remains unverified. An unrelated `docs/release-notes.md` edit selects neither workspace.

```json
{
  "workspace": "apps/reader",
  "modules": { "library": { "root": "library", "manifest": "library/src/main/module.json5" } },
  "products": { "reader": { "dependsOn": ["library"] }, "samples": { "dependsOn": [] } },
  "lockfile": "oh-package-lock.json5",
  "job": {
    "name": "reader-release-assemble",
    "pathPrefixes": ["apps/reader/library/src/main/resources/", "apps/reader/oh-package-lock.json5"],
    "targets": ["reader"],
    "manifestValidation": "npm run check:ark-manifests -- reader",
    "compilation": "hvigorw -p product=reader assembleHap",
    "runner": "HarmonyOS SDK runner"
  }
}
```
