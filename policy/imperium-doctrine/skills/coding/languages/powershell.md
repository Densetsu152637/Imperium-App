# Language guide: PowerShell

Role: shared. Lane: core. Load when: writing or reviewing PowerShell scripts or modules.

## Paradigm

- Procedural orchestration with small advanced functions passing objects through the pipeline, quoted paths and explicit failure handling, per the [language defaults](../conventions.md#language-defaults).

## Conventions

- Approved verbs (`Get-Verb`) in `Verb-Noun` function names with a singular noun; `PascalCase` parameters; full cmdlet names, not aliases, in scripts.
- `[CmdletBinding()]` and typed `param()` blocks with validation attributes (`[ValidateNotNullOrEmpty()]`, `[ValidateSet()]`); `SupportsShouldProcess` for functions that change state.
- Lint with PSScriptAnalyzer; format with `Invoke-Formatter` (PSScriptAnalyzer) or the editor's formatter with a shared settings file.
- Errors: `$ErrorActionPreference = 'Stop'` or `-ErrorAction Stop` on calls that must not fail silently; `try`/`catch`/`finally`; check `$LASTEXITCODE` after native executables.
- `Set-StrictMode -Version Latest` in scripts and modules.
- Modules: a manifest (`.psd1`) with explicit `FunctionsToExport`; comment-based help on public functions.
- State the minimum edition (Windows PowerShell 5.1 or PowerShell 7) and avoid features beyond it.

## Safety

- Never use `Invoke-Expression` on input; pass arguments as arrays or splatted hashtables.
- Store credentials as `PSCredential` or `SecureString` from a secret store, never plain text in scripts.
- Comparison operators are case-insensitive by default (`-eq`); use `-ceq` where case matters. A collection on the left of `-eq` filters instead of comparing; put `$null` on the left (`$null -eq $x`).
- Output from every uncaptured expression joins the function's return value; suppress unwanted output.

## Performance

- Prefer collecting loop output directly (`$result = foreach (...) { ... }`) or a `[System.Collections.Generic.List[object]]` over `+=` on arrays, because `+=` copies the whole array each time.
- Prefer provider-side filtering (`-Filter` on the source cmdlet, or server-side queries) over `Where-Object` after retrieving everything.
- Prefer the `foreach` statement or `.ForEach()` over `ForEach-Object` in hot loops, because pipeline cmdlet overhead is per item.
- Prefer `$null = ...` or `[void]` over `| Out-Null`, because the pipeline adds overhead.
- Prefer `[System.Text.StringBuilder]` or `-join` over repeated string `+=`.
- Prefer hashtables for lookups over `Where-Object` searches inside loops.
- Prefer `ForEach-Object -Parallel` (PowerShell 7) or thread jobs for independent I/O-bound work, with `-ThrottleLimit`.
- Prefer .NET methods (`[System.IO.File]::ReadLines`) over `Get-Content` for very large files, because `Get-Content` wraps every line in an object.

## Workloads

- Administration at scale: `Invoke-Command` against many computers in one call rather than looping sessions.
- Data processing: `Import-Csv` streamed through the pipeline; avoid holding large collections when a pipeline suffices.

## Tooling

- `Invoke-ScriptAnalyzer -Path . -Recurse -Settings PSScriptAnalyzerSettings.psd1`
- Tests: Pester (`Invoke-Pester`)
- Timing: `Measure-Command`
