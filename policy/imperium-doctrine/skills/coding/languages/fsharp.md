# Language guide: F#

Role: shared. Lane: core. Load when: writing or reviewing F# code.

## Paradigm

- FP-first with algebraic modelling and explicit effects, plus idiomatic .NET interop, per the [language defaults](../conventions.md#language-defaults): records and discriminated unions, exhaustive `match`, pipelines (`|>`), immutable by default.

## Conventions

- Follow the F# style guide and coding conventions: `camelCase` values and functions, `PascalCase` types, modules and members.
- Format with Fantomas; lint with FSharpLint.
- Errors: `Result` and `Option` for expected failure with computation expressions (`result { }` from a library or custom builders); exceptions for exceptional cases and at .NET boundaries.
- Async: `task { }` for .NET interop and performance, `async { }` where its cancellation model is wanted; pass `CancellationToken`.
- File order matters: dependencies before dependents in the project file.

## Safety

- Incomplete pattern matches are warnings; make them errors.
- `null` from .NET APIs: check at the boundary (`Option.ofObj`).
- Mutable records and `ref` cells shared across threads need synchronisation.

## Performance

- Prefer arrays and `Array` module functions over lists in hot or indexed code, because lists are linked.
- Prefer `[<Struct>]` records and unions for small, short-lived values, because they avoid heap allocation.
- Prefer `Seq` for lazy, partly consumed pipelines and arrays or lists for repeatedly enumerated data, because `Seq` re-evaluates.
- Prefer `inline` for small generic numeric functions in hot paths.
- Prefer `Span<T>` and `ReadOnlySpan<T>` for parsing, and `StringBuilder` or `String.concat` for building text.
- Prefer `task { }` over `async { }` in hot .NET-facing code, because it has lower overhead.

## Workloads

- Data scripts: FSharp.Data type providers for CSV and JSON, Deedle or a dataframe library for analysis.
- Web: Giraffe, Saturn or Falco on ASP.NET Core with async I/O throughout.

### Fable and Elmish

Use this path when the affected project uses Fable and Elmish for its client. Server-only F# uses the existing Workloads and Tooling sections. Follow the changed message from dispatch through `update` to the model and returned `Cmd`, then inspect the view for that model. Check every branch touched by the change. The view builds markup and registers event callbacks. Start timers and other effects through deferred commands.

For example, let the timer command dispatch `TimerElapsed` with the identity captured when it was created. Clearing the pending identity on navigation allows a late completion to be ignored even if the timer cannot be cancelled. A new visit takes a new identity.

```fsharp
open Elmish

type Page = Summary | Details

type Model = {
    Page: Page
    NextTimer: int
    PendingTimer: int option
    Ready: bool
}

type Msg = OpenDetails | NavigateAway | TimerElapsed of int

let initial = { Page = Summary; NextTimer = 1; PendingTimer = None; Ready = false }

let update (startTimer: int -> Cmd<Msg>) msg model =
    match msg with
    | OpenDetails ->
        let token = model.NextTimer
        { Page = Details; NextTimer = token + 1; PendingTimer = Some token; Ready = false },
        startTimer token
    | NavigateAway ->
        { model with Page = Summary; PendingTimer = None; Ready = false }, Cmd.none
    | TimerElapsed token when model.Page = Details && model.PendingTimer = Some token ->
        { model with PendingTimer = None; Ready = true }, Cmd.none
    | TimerElapsed _ ->
        model, Cmd.none

let view render model dispatch =
    let label =
        match model.Page, model.Ready with
        | Summary, _ -> "Summary"
        | Details, false -> "Waiting"
        | Details, true -> "Ready"

    render label (fun () -> dispatch NavigateAway)
```

Use the project's configured update and render tests. Supply a command factory that records scheduled timer identities and returns deferred messages. Render each resulting model twice with a dispatch spy. Both should display the same label, and the spy should record no dispatch or timer start during rendering. Invoke the registered Back callback separately and expect one `NavigateAway` dispatch.

| Message | View label | Pending timer | Timer command |
| ------- | ---------- | ------------- | ------------- |
| OpenDetails | Waiting | 1 | 1 |
| NavigateAway | Summary | none | none |
| TimerElapsed 1 | Summary | none | none |
| OpenDetails | Waiting | 2 | 2 |
| TimerElapsed 1 | Waiting | 2 | none |
| TimerElapsed 2 | Ready | none | none |

After the second `OpenDetails`, `TimerElapsed 1` leaves the view Waiting with timer 2 still pending. `TimerElapsed 2` changes the view to Ready and clears the pending timer. If removing the identity check lets the previous timer set the new page to Ready, the stale case must fail. If moving timer work into the view schedules work again on render, the render spy must fail. Record the configured test and indicate when browser scheduling or the target build was not exercised.

## Tooling

- `dotnet fantomas --check .`
- FSharpLint (`dotnet fsharplint lint`)
- `dotnet test` (Expecto, xUnit or NUnit)
- BenchmarkDotNet; `dotnet-trace` for profiling
