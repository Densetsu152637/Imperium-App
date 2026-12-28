# Language guide: C#

Role: shared. Lane: core. Load when: writing or reviewing C# code.

## Paradigm

- Object-oriented with cohesive types, interfaces at boundaries and composition, per the [language defaults](../conventions.md#language-defaults); use records, pattern matching and LINQ for functional data transformation.
- Use the [object-oriented](../patterns/object-oriented.md) guide; Unity DOTS code follows the [data-oriented rules](../patterns/data-oriented.md#c-unity-dots).

## Conventions

- .NET naming: `PascalCase` types, methods and properties; `camelCase` locals and parameters; `_camelCase` private fields; `I` prefix for interfaces; `Async` suffix for awaitable methods.
- Format with `dotnet format` driven by `.editorconfig`; enable the .NET analyzers (`<AnalysisLevel>latest-recommended</AnalysisLevel>`) and `<TreatWarningsAsErrors>true</TreatWarningsAsErrors>`; add StyleCop.Analyzers where the project uses it.
- Enable nullable reference types (`<Nullable>enable</Nullable>`); avoid the null-forgiving `!` operator without a reason.
- Errors: exceptions for exceptional cases, `Try...` patterns or result types for expected failures; never `catch (Exception)` without rethrow or logging at a boundary; use `using` declarations for `IDisposable`.
- Async: `async`/`await` end to end, `CancellationToken` parameters on I/O methods, no `.Result` or `.Wait()`; `ConfigureAwait(false)` in library code.
- Layout: one public type per file, file-scoped namespaces, dependency injection through constructors.

## Safety

- `async void` loses exceptions; use it only for event handlers.
- Build SQL with parameters (or an ORM), never string interpolation; validate deserialised input; avoid `BinaryFormatter`.
- `IDisposable` leaks: dispose `HttpResponseMessage`, streams and database connections; reuse `HttpClient` through `IHttpClientFactory`.
- Mutable structs and defensive copies of `readonly` fields cause silent bugs; make structs `readonly`.

## Performance

- Prefer `Span<T>`, `ReadOnlySpan<T>` and `Memory<T>` over substring and array copies when parsing, because slicing then allocates nothing.
- Prefer `ArrayPool<T>.Shared` or `RecyclableMemoryStream` over allocating large temporary buffers per call.
- Prefer `StringBuilder` or interpolated string handlers over repeated concatenation.
- Prefer plain loops over LINQ in measured hot paths, because LINQ allocates enumerators and delegates; keep LINQ elsewhere for clarity.
- Prefer `sealed` classes where inheritance is not intended, because the JIT can devirtualise calls.
- Prefer `readonly struct` for small immutable values and classes for large or shared data; avoid boxing value types through `object` or non-generic interfaces.
- Prefer `ValueTask` for hot async methods that usually complete synchronously.
- Prefer `Dictionary` with known capacity, and `FrozenDictionary` or `FrozenSet` (.NET 8+) for read-only lookups built once.
- Prefer source-generated `System.Text.Json` serialisation and `[GeneratedRegex]` over reflection-based and runtime-built equivalents.
- Prefer `Channel<T>` and bounded producers over unbounded queues.

## Workloads

- ASP.NET Core: async I/O throughout, response caching and output caching, pooled `DbContext` and no-tracking queries for reads, avoid N+1 with projections or `Include`.
- Data processing: streaming with `IAsyncEnumerable<T>`, `System.IO.Pipelines` for high-throughput parsing.
- Unity: avoid per-frame allocations in `Update`, cache component lookups, use the Burst compiler and Jobs for hot loops.
- Startup: ReadyToRun or Native AOT for CLIs and serverless functions where trimming is acceptable.

## Tooling

- `dotnet format --verify-no-changes`
- `dotnet build -warnaserror` with analyzers enabled
- `dotnet test` (xUnit, NUnit or MSTest)
- `dotnet list package --vulnerable`
- Benchmarks and profiling: BenchmarkDotNet, `dotnet-trace`, `dotnet-counters`, Visual Studio or JetBrains profilers
