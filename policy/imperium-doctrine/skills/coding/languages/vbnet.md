# Language guide: Visual Basic .NET

Role: shared. Lane: core. Load when: writing or reviewing Visual Basic .NET code.

## Paradigm

- Object-oriented with cohesive types and interfaces at boundaries, as for [C#](csharp.md); LINQ for data transformation.

## Conventions

- `Option Strict On`, `Option Explicit On` and `Option Infer On` at project level.
- .NET naming: `PascalCase` types, methods and properties, `camelCase` locals and parameters.
- Format with `dotnet format` and `.editorconfig`; enable the .NET analyzers and treat warnings as errors.
- Errors: `Try`/`Catch` with specific exception types, `Using` blocks for `IDisposable`; avoid `On Error` statements in new code.
- Async: `Async`/`Await` end to end with `CancellationToken`.

## Safety

- With `Option Strict Off`, late binding and implicit narrowing conversions hide errors; keep it on.
- `And` and `Or` evaluate both sides; use `AndAlso` and `OrElse` for short-circuiting, especially with null checks.
- Parameterise SQL; never concatenate input.

## Performance

- Prefer `AndAlso`/`OrElse` over `And`/`Or` in conditions, because they skip needless evaluation.
- Prefer `StringBuilder` over `&=` string building in loops.
- Prefer typed generic collections (`List(Of T)`, `Dictionary(Of TKey, TValue)`) over `ArrayList`, `Collection` and `Object`, because they avoid boxing and late binding.
- Prefer the other .NET performance items in the [C# guide](csharp.md#performance), which apply equally.

## Workloads

- WinForms and WPF: keep long work off the UI thread with `Await`; update controls on the UI thread only.

## Tooling

- `dotnet format --verify-no-changes`
- `dotnet build -warnaserror`
- `dotnet test`
