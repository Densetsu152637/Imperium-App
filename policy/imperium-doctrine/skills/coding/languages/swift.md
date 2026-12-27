# Language guide: Swift

Role: shared. Lane: core. Load when: writing or reviewing Swift code.

## Paradigm

- Object-oriented plus functional, value-oriented design with idiomatic framework conventions, per the [language defaults](../conventions.md#language-defaults).
- Prefer `struct` and `enum` with associated values over classes; use classes (or actors) for identity, shared mutable state or framework lifecycles; protocols with extensions for abstraction.

## Conventions

- Follow the Swift API Design Guidelines: clarity at the point of use, `lowerCamelCase` members, `UpperCamelCase` types, argument labels that read as phrases.
- Format with swift-format or SwiftFormat; lint with SwiftLint using a checked-in `.swiftlint.yml`.
- Errors: `throws` with typed error enums for recoverable failures; `Result` for stored outcomes; `fatalError` and `precondition` only for programmer errors; avoid `try!` outside tests.
- Optionals: `guard let` and `if let` over force-unwrapping (`!`); no implicitly unwrapped optionals except framework outlets.
- Concurrency: use `async`/`await`, actors for shared mutable state, and `Sendable` conformance. Swift 6 strict concurrency checking is the default in the project's selected Swift 6 language mode. Keep the project's selected language mode and verify concurrency with its supported settings. A Swift 5 target can use complete concurrency checking within that mode.
- Access control: `private` and `internal` by default; `final` on classes not designed for subclassing.

## Safety

- Retain cycles: capture `[weak self]` in escaping closures stored by `self`; check delegate references are `weak`.
- Data races: never touch UI off the main actor; mark UI types `@MainActor`.
- Integer overflow traps at runtime; use `&+` only where wrapping is intended.
- `unowned` crashes if the referent is gone; prefer `weak` unless lifetime is guaranteed.

## Performance

- Prefer value types with copy-on-write collections over classes for data, because they reduce reference counting and avoid shared-state bugs.
- Prefer `final` classes and `private` members, because the compiler can devirtualise and inline.
- Prefer `reserveCapacity` for arrays and strings built in loops.
- Prefer `ContiguousArray` for arrays of classes or `@objc` types in hot paths, because it avoids bridging overhead.
- Prefer generics with concrete types over `any Protocol` existentials in hot code, because existentials box and dispatch dynamically; `some Protocol` keeps static dispatch.
- Prefer `lazy` sequences for chained transformations over large collections that are partly consumed.
- Prefer `Substring` and `String.UTF8View` for parsing over repeated `String` conversion and integer indexing.
- Prefer whole-module optimisation in release builds (the default in Xcode release configurations).

## Workloads

- SwiftUI: keep view bodies cheap, split views so state changes invalidate small subtrees, use `@Observable` (Observation) for fine-grained updates, `LazyVStack` and `List` for long collections, stable `id`s.
- UIKit: reuse cells, decode and resize images off the main thread.
- Server-side Swift: SwiftNIO-based frameworks with non-blocking I/O; no blocking calls on event loops.
- Numeric: Accelerate (vDSP, BLAS) and SIMD types.

## Tooling

- `swift-format lint --recursive .` or `swiftformat --lint .`
- `swiftlint --strict`
- Tests: XCTest or Swift Testing (`swift test`, `xcodebuild test`)
- Profiling: Instruments (Time Profiler, Allocations, Leaks), `swift build -c release` for benchmarks
