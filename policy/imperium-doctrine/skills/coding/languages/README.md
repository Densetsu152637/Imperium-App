# Language guides

Role: shared. Lane: core. Load when: writing or reviewing code in a language; load only that language's guide. A React file (`.jsx` or `.tsx`, or a React component or hook in `.js` or `.ts`) loads both react.md and typescript-javascript.md; plain `.js` or `.ts` loads only typescript-javascript.md.

Load under the [coding standards loading rule](../SKILL.md#apply-these-rules). Each guide applies a language's mainstream community conventions. Project configuration (formatter settings, lint rule sets, style guides, toolchain versions) wins over a guide; a surrounding file's style is not a project convention. The [language defaults](../conventions.md#language-defaults) table stays the paradigm summary, and each guide's Paradigm section agrees with it.

## Template

Every guide has the same six sections, kept short and checkable (a guide may add subsections, such as SQL dialect notes):

1. **Paradigm**: the default paradigm and how to apply it in that language.
2. **Conventions**: naming, layout, formatter and linter with recommended rule sets, error handling, modules and packages, typing.
3. **Safety**: pitfalls that cause defects or vulnerabilities.
4. **Performance**: optimisations a reviewer looks for, each as "prefer X over Y because Z".
5. **Workloads**: recipes for common workloads with their typical wins.
6. **Tooling**: commands to enforce the guide in CI.

## Using a guide

- Writing: follow Paradigm and Conventions for new code, check Safety before finishing, and use Performance and Workloads where the code is on a hot path or handles large inputs.
- Reviewing: check new or changed code against Paradigm, Conventions and Safety, and look for missed Performance and Workloads items. Rank and route performance findings with the [performance review guide](../performance.md#review-findings). Safety violations and paradigm deviations in new code are defects; style already enforced by the project's formatter or linter is not reported; other convention points are improvements.
- Tooling: run the project's configured tools; where a project has none, the Tooling section names the usual set. Flags and rule names are given only where they are stable; check the tool's documentation for the installed version.
- Mixed code (for example SQL inside Python, or shaders inside a C++ engine) uses each language's guide for its part.

### Choose the review check

1. Identify the changed boundary and its callers. Confirm the supported version and checks in the project's manifest and CI workflow. Before reviewing, run available configured analyzers through the [approved check path](../../ci-and-hardware/SKILL.md#ci-first-checks) and record unavailable checks. For explicit tooling checks, use the chosen guide's Tooling section.
2. Use the [Index](#index) to choose the relevant guide and cases below. For a resource, record who acquires it, who can borrow it and who releases it on success, error or cancellation. For state, record the allowed transitions and who can write them. For failures, record what the caller observes and how to verify cleanup.
3. Run a working case and a near-miss that changes only the decision under review. Expect the first to pass and the second to fail for the stated reason. Record the tool version, fixture, result and limits under [coding validation](../SKILL.md#validation-and-completion). If the near-miss passes, confirm the target and flags are active. Add a behavior check for undetected failures or mark the claim unverified.

### Check public and generated contracts

- **[TypeScript](typescript-javascript.md#conventions).** Exercise the [failure contracts](typescript-javascript.md#failure-contracts) with a rejected dependency and a failed input assertion. An async caller must receive the typed rejection, and valid input must narrow through the synchronous assertion. If an exported function would infer an implementation-specific result, give it an explicit boundary signature. Compile a consumer against the public type, then return an undocumented variant in the implementation. Expect a compiler mismatch at the exported boundary. Restore the declared shape or revise the contract with its callers.
- **[Dart](dart.md#conventions).** For an async lookup, compare success with a known recoverable dependency failure. The caller should receive a successful or recoverable result value respectively. The recoverable case must retain its cause. Inject a programming error separately and confirm it still surfaces as an error. For changed generated output, locate the canonical input and the repository's regeneration entry point. Change an annotated input and confirm the stale generated binding fails the analyzer or generation-diff check. Regenerate, test the consumer and run the generator again. The second run should leave the diff unchanged.
- **[F#](../design.md#decoupling-and-interfaces).** For a module that looks up and saves invoices, use a fake storage dependency with a call log. Make the real storage adapter unavailable in the fixture and fail on any attempt to use it. A present record must log one lookup and one save of that record. A missing record must log one lookup and no save. Ignoring the lookup or always skipping the save fails these assertions. Trace unexpected calls to the adapter wiring and rerun both cases.
- **[Perl](perl.md#conventions).** On a compatible baseline, `sub quote ($name, $unit = 'item')` lets a caller omit the unit. Test default, supplied and excess arguments on the minimum supported Perl. With `@EXPORT_OK`, test explicit public import, private import rejection and absence when the caller requests no imports. In a project using Moo, a required cents attribute has `is => 'ro'` and an `isa` check for decimal digits. Confirm that valid construction exposes the amount and that missing or invalid construction and attempted mutation each fail.
- **[PHP](php.md#tooling).** For a project using Composer scripts for its checks, seed formatting drift in one fixture and a type mismatch in a separate fixture. Each configured check should reject its own defect. If it passes, verify the script includes the affected source and calls the configured executable.

### Check resource and state ownership

- **[C++](cpp.md#conventions).** Count releases after moving an owner and exiting early. Expect one release in each scenario. A borrow after destruction should fail the configured lifetime check or a sanitizer run that reads the freed buffer. Stop a fixture worker while it still has access to shared data and assert that it exits before the data is destroyed. For a template interface, build one conforming client and a second missing the required operation. On C++20 or newer, the project can use `std::span` and a concept. On C++17, use its existing borrow representation and template constraint, such as substitution failure with `std::void_t`. Check that the second build fails at the intended constraint and that the supported compiler rejects no feature in the first build.
- **[Rust](rust.md#conventions).** For a public trait whose implementation set belongs to its owning crate, use a public sealing supertrait in a private module. Compile a downstream caller using a supported implementation and a separate one that defines its own implementation. Expect the latter to fail because it cannot meet the sealing bound. Check private-module visibility if it succeeds.
- **[Kotlin](kotlin.md#conventions).** `apply` and `also` return the receiver (`this` and `it` respectively). `run`, `with` and `let` return a computed result (`this`, `this` and `it`). `with` takes the receiver as an argument. Test that `invoice?.let { it.total }` returns the total. Swapping `let` for `also` returns the invoice. Keep a computed extension like `Invoice.totalInCents` with its receiver. Moving a projection of an internal amount into a consumer module should fail visibility checking. For `InvoiceStore by backing` with a `save` override, call through `InvoiceStore`. Expect one forwarded lookup and no audit, then one write and one audit event. Removing the override should fail the audit assertion.
- **[Swift](swift.md#conventions).** Under the target's strict concurrency check, compile a legal main-actor state update and a detached task that tries to mutate the same state directly. Expect the direct mutation to fail at the isolation boundary. On targets opting into Swift 6.2 caller isolation, identify CPU-bound async work that should leave the default isolation domain. Verify an explicit `@concurrent` boundary on supported targets and measure responsiveness under representative CPU load. At a cache boundary, use a controlled fake to delay completion and confirm a late result cannot repopulate an invalidated entry. If actor responsiveness or stale-result rejection regresses, check the execution boundary or the cache's invalidation guard.

### Check failure behavior

- **[Go](go.md#conventions).** If constructor settings can vary independently, exercise a functional-options form such as `NewReader(source, WithBufferSize(4096))` against the baseline typed constructor with omitted defaults. Test default behavior, a single override and an invalid size. A zero-value counter can also satisfy the ordinary counter contract. Assert that first use starts at 0 and increments normally without initialization. At an error boundary, replacing `%w` with `%v` should make the cause-identity assertion fail.
- **[Python](python.md#conventions).** Include a private decoder in the configured annotation check. Removing its argument or return annotation must fail the check even when the public caller remains typed. Exercise a file reader with a valid file, a missing path and a decoder that fails after the open succeeds. Observe file closure and the decoder failure in that last case. Check the error boundary if the decoder failure surfaces as a missing-file outcome.
- **[Solidity and its client](solidity.md#workloads).** Resolve `decimals()` at runtime for the chain and contract, cache validated metadata by both keys and convert with integer or decimal-string arithmetic. Use the same contract address for both offline chains, warm the cache on A, then display the same raw balance on B. Repeat in the opposite order.

  | Fixture chain | Decimals | Raw balance | Expected display |
  | ------------- | -------- | ----------- | ---------------- |
  | A | 6 | 9007199254740993 | 9007199254.740993 |
  | B | 8 | 9007199254740993 | 90071992.54740993 |
  | C | lookup failed | 9007199254740993 | withheld |
  | D | invalid | 9007199254740993 | withheld |

  Use the exact expected displays. An address-only cache should fail the assertion for the second chain. Coercing the raw JavaScript value to `Number` should fail the exact display even on the first chain. Warm the cache on A before testing C and D, using the same address. Run both through the [token balance display example](solidity.md#token-balance-display). Expect no scaled output, the original lookup failure for C and a validation failure for D.

- **Service retries.** Start at [interface design](../design.md#decoupling-and-interfaces) and use [debugging](../../debugging/SKILL.md) for an active incident. Use a fake clock and seeded randomness to check bounded jittered backoff, elapsed and attempt limits, and cancellation. For a breaker configured with one half-open probe, trip it at the configured threshold. An ordinary request while open must skip the dependency. Advance the fake clock to the half-open window and hold the allowed probe in the fake dependency. Send an ordinary request while the probe is held. The ordinary request must get the configured rejection and the call count must increase only once. A successful probe should close the breaker and let the next ordinary request reach the dependency. Repeat with a failed probe and verify that the breaker reopens and blocks the next call. Also verify safe feedback for permanent failure and exhausted budget. If an assertion fails, check the failure classification, probe admission or transition that produced it.

### Check refactor and removal evidence

- **Refactor.** Use [coding validation](../SKILL.md#validation-and-completion) to select checks for a material change with uncovered behavior. For a parser, compare the successful result and the malformed-input failure on the old and new revisions. Use the [CI-first check path](../../ci-and-hardware/SKILL.md#ci-first-checks) and mark unavailable or pending evidence unverified. Investigate any difference against the intended contract.
- **Removal.** Follow [readability](../design.md#readability) and [change hygiene](../maintainability.md#change-hygiene). For an indirect candidate, inspect package exports, consumer contracts, runtime registrations, dynamic imports and dependency declarations before removing it. Smoke-test the affected packaged entry point. A missing plugin after removing a string-registered target means the candidate was live. Restore that change and trace the registration.

## Index

| Language | Guide |
| -------- | ----- |
| Python | [python.md](python.md) |
| TypeScript, JavaScript | [typescript-javascript.md](typescript-javascript.md) |
| ArkTS (hosted check selection) | [typescript-javascript.md](typescript-javascript.md#affected-angular-and-arkts-checks) |
| React (JSX, TSX) | [react.md](react.md), loaded with [typescript-javascript.md](typescript-javascript.md) |
| Rust | [rust.md](rust.md) |
| Go | [go.md](go.md) |
| C | [c.md](c.md) |
| C++ | [cpp.md](cpp.md) |
| C# | [csharp.md](csharp.md) |
| Java | [java.md](java.md) |
| Kotlin | [kotlin.md](kotlin.md) |
| Swift | [swift.md](swift.md) |
| Objective-C | [objective-c.md](objective-c.md) |
| Dart, Flutter | [dart.md](dart.md) |
| SQL (all dialects) | [sql.md](sql.md) |
| Ruby, Rails | [ruby.md](ruby.md) |
| PHP | [php.md](php.md) |
| Perl | [perl.md](perl.md) |
| GDScript | [Godot scene contracts](godot-scene.md#godot-scene-contracts) |
| Lua, LuaJIT | [lua.md](lua.md) |
| R | [r.md](r.md) |
| Julia | [julia.md](julia.md) |
| MATLAB, Octave | [matlab-octave.md](matlab-octave.md) |
| Scala | [scala.md](scala.md) |
| Haskell | [haskell.md](haskell.md) |
| OCaml, ReasonML | [ocaml.md](ocaml.md) |
| F# | [fsharp.md](fsharp.md) |
| Elixir, Erlang, Gleam | [beam.md](beam.md) |
| Clojure, ClojureScript | [clojure.md](clojure.md) |
| Common Lisp, Scheme, Racket | [lisp-family.md](lisp-family.md) |
| Zig | [zig.md](zig.md) |
| Nim | [nim.md](nim.md) |
| D | [d.md](d.md) |
| Fortran | [fortran.md](fortran.md) |
| COBOL | [cobol.md](cobol.md) |
| Ada, SPARK | [ada.md](ada.md) |
| Visual Basic .NET | [vbnet.md](vbnet.md) |
| Groovy, Gradle Groovy DSL, Jenkins pipelines | [groovy.md](groovy.md) |
| Elm | [elm.md](elm.md) |
| Crystal | [crystal.md](crystal.md) |
| Solidity | [solidity.md](solidity.md) |
| Bash, POSIX sh, zsh | [shell.md](shell.md) |
| PowerShell | [powershell.md](powershell.md) |
| HTML | [html.md](html.md) |
| CSS, SCSS, Sass | [css.md](css.md) |
| WebAssembly | [webassembly.md](webassembly.md) |
| GLSL, HLSL, WGSL, Metal Shading Language | [shaders.md](shaders.md) |
| CUDA, HIP, OpenCL | [gpu-compute.md](gpu-compute.md) |
| Verilog, SystemVerilog, VHDL | [hdl.md](hdl.md) |
| Assembly (x86-64, ARM64) | [assembly.md](assembly.md) |
| Prolog | [prolog.md](prolog.md) |
| Terraform, OpenTofu (HCL) | [terraform.md](terraform.md) |
| Nix | [nix.md](nix.md) |
| Make, CMake | [build-systems.md](build-systems.md) |
| YAML, JSON, TOML | [config-formats.md](config-formats.md) |

For a language with no guide, apply the Template using its official style guide, formatter and linter, and keep its paradigm consistent with the closest row of the [language defaults](../conventions.md#language-defaults).
