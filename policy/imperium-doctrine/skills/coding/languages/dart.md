# Language guide: Dart

Role: shared. Lane: core. Load when: writing or reviewing Dart or Flutter code.

## Paradigm

- Object-oriented with functional, immutable data: immutable classes (`final` fields, `const` constructors), sealed classes with exhaustive `switch` (Dart 3), records and pattern matching for small results.
- Flutter: composition of small widgets; state in a dedicated state-management layer (the project's choice of Provider, Riverpod, Bloc or similar).

## Conventions

- Follow Effective Dart: `lowerCamelCase` members, `UpperCamelCase` types, `lowercase_with_underscores` files and packages.
- Format with `dart format`; lint with `dart analyze` using `package:lints/recommended.yaml` (or `package:flutter_lints/flutter.yaml` in Flutter apps); enable strict analysis modes (`strict-casts`, `strict-inference`, `strict-raw-types`) where the project allows.
- Sound null safety: avoid `!` without a proven invariant; prefer `late` only with guaranteed initialisation.
- Errors: Dart boundaries must return an explicit result or sealed outcome for expected recoverable failures, keep `Error` for programming defects, avoid broad `Error` catches, and await every `Future` (the `unawaited_futures` lint). Convert a known recoverable dependency exception into that outcome and preserve its cause. Let unexpected failures propagate.
- Packages: `lib/src/` for private implementation with exports from `lib/`.

For Dart 3, a sealed result can make the affected caller handle both outcomes. Use the established result type on older supported targets. For an authorized contract change, update affected consumers and their tests with the boundary.

```dart
import 'dart:async';

sealed class LookupResult {}

final class Found extends LookupResult {
  Found(this.value);
  final String value;
}

final class Unavailable extends LookupResult {
  Unavailable(this.cause);
  final TimeoutException cause;
}

Future<LookupResult> lookup(Future<String> Function() read) async {
  try {
    return Found(await read());
  } on TimeoutException catch (cause) {
    return Unavailable(cause);
  }
}
```

## Safety

- Unawaited futures lose errors; use `unawaited` only deliberately.
- Using `BuildContext` after an `await` in a widget that may be disposed: check `mounted` first.
- Dispose controllers, streams and subscriptions in `dispose`.

## Performance

- Prefer `const` constructors for widgets and values, because Flutter skips rebuilding identical `const` subtrees.
- Prefer `ListView.builder` and other lazy builders over building all children for long lists.
- Prefer splitting large `build` methods into smaller widgets so state changes rebuild less.
- Prefer `Isolate.run` (or `compute`) for heavy parsing and computation, because the UI isolate must stay responsive.
- Prefer `StringBuffer` over repeated string concatenation.
- Prefer typed data lists (`Float64List`, `Uint8List`) for large numeric or byte data.
- Prefer avoiding `saveLayer`-triggering effects (`Opacity` on large subtrees, clips) in animations; use `AnimatedOpacity` or `FadeTransition`.

## Workloads

- Flutter apps: profile in profile mode, not debug; cache images with appropriate sizes (`cacheWidth`); keep frame build and raster times under budget.
- Server or CLI Dart: ahead-of-time compile with `dart compile exe` for fast startup.

## Tooling

- `dart format --output=none --set-exit-if-changed .`
- `dart analyze --fatal-infos` (or `flutter analyze`)
- `dart test` or `flutter test`
- Profiling: Flutter DevTools (performance, CPU and memory views)
