# Language guide: Go

Role: shared. Lane: core. Load when: writing or reviewing Go code.

## Paradigm

- Procedural composition with small interfaces, explicit errors and explicit concurrency ownership, per the [language defaults](../conventions.md#language-defaults).
- Accept interfaces, return concrete types; define interfaces at the consumer; keep goroutine lifetimes owned by the function that starts them.

## Conventions

- Effective Go and Go Code Review Comments: `MixedCaps` names, exported names capitalised, short receiver names, short lower-case package names without underscores or mixedCaps (no `util` or `common`), no `Get` prefix on getters.
- Format with `gofmt` (or `goimports`); lint with `go vet` plus staticcheck, usually through golangci-lint with `errcheck`, `staticcheck`, `govet`, `ineffassign`, `unused`, and `gosec` for services.
- Errors: return `error` last; wrap with `fmt.Errorf("context: %w", err)`; compare with `errors.Is` and `errors.As`; never discard errors silently; `panic` only for programmer errors.
- Context: pass `context.Context` as the first parameter to anything that blocks or does I/O; honour cancellation.
- Layout: `cmd/` for binaries, `internal/` for private packages; Go modules with a tidy `go.mod`.

## Safety

- Data races: run tests with `-race`; never share maps across goroutines without synchronisation.
- Goroutine leaks: every goroutine needs an exit path (context cancellation or a closed channel).
- Loop variables are per-iteration since Go 1.22; older module versions capture a shared variable.
- `nil` interfaces holding `nil` pointers are not `nil`; return a literal `nil` error.
- Close response bodies and files with `defer` after checking the error; do not `defer` inside long loops.
- Use `html/template` (not `text/template`) for HTML, and `database/sql` placeholders for queries.

## Performance

- Prefer preallocating slices and maps (`make([]T, 0, n)`, `make(map[K]V, n)`) when the size is known, because growth reallocates and copies.
- Prefer `strings.Builder` or `bytes.Buffer` over `+=` string building.
- Prefer passing large structs by pointer and small ones by value; check escape analysis (`go build -gcflags=-m`) in hot code, because heap escapes add GC load.
- Prefer `sync.Pool` for frequently allocated temporary buffers on hot paths.
- Prefer `strconv` over `fmt.Sprintf` for number conversion in hot paths.
- Prefer `bufio.Reader` and `bufio.Writer` over unbuffered I/O.
- Prefer a bounded worker pool or `errgroup` with `SetLimit` over one goroutine per item for large inputs.
- Prefer `[]byte` APIs over converting between `string` and `[]byte` repeatedly.
- Prefer struct field ordering from largest to smallest alignment to cut padding in large slices of structs.
- Prefer profile-guided optimisation (`default.pgo` in the main package) for long-running services.

## Workloads

- HTTP services: reuse `http.Client` (it pools connections), set server and client timeouts, stream bodies with `io.Copy`, and bound concurrency.
- Data pipelines: stage goroutines connected by bounded channels, with cancellation through `context`.
- JSON-heavy services: decode with `json.Decoder` from streams; consider code-generated or faster encoders only after profiling.
- CLIs: single static binary; keep `init` work minimal for fast startup.

## Tooling

- `gofmt -l .` (empty output required) or `goimports`
- `go vet ./...` and `golangci-lint run`
- `go test -race ./...`
- `govulncheck ./...` for vulnerabilities
- Profiling and benchmarks: `go test -bench . -benchmem`, `pprof` (`go tool pprof`), `go tool trace`
