# Rust build and reuse audit

## Where to measure

Start with the slowest required job. At App revision `a0803022d` the [workspace](../../Cargo.toml)
had 39 members and 121 direct internal dependencies across all target configurations, counting
normal and build dependencies and excluding development dependencies. Core and Engine accounted
for 313,040 of 675,321 physical Rust lines under member `src` directories, including comments
and inline tests. These counts show where to inspect dependencies. They do not predict build times.

[Linux shard 2](https://github.com/Densetsu152637/Imperium-App/actions/runs/52473141758/job/162332255253)
reported a cache miss, a 50.47 s development build, a 489 s test build and 344.473 s in nextest.
This is one observation. Both shards can compile the same test targets because nextest partitions
execution after the build. Shard 1 also runs separate Cargo stages.

[The Rust check](../../scripts/check-rust.sh) uses its existing log to produce a job summary
of Cargo test builds in invocation order and nextest execution. Missing or unrecognized lines
leave a gap. Inspect the job log for cache status and failed stages. No extra build runs and no
log files are uploaded by this summary.

Compare Linux and Windows separately. For each revision, collect at least five matched runs per
cache condition with the same toolchain, runner class, features and test selection. Separate
cache misses from restored builds and record the edit that triggered each rebuild. Compare median
and range for compilation, execution and time to the required gate, including queue delay.
Before sharing a test archive between shards, count its upload, download and unpacking costs.
Keep a split only if the benefit exceeds the observed spread with unchanged test coverage.

## Reuse decisions

- The protocol owns the conversion from `ToolDefinition` to `ToolSpec`. Providers apply schema
  changes first. Catalog ranking and tool-call repair use the same Unicode edit distance.
  Lookup retains its bounded distance because it can stop early.
- The API crate owns the daemon child environment marker. Existing Tools and Local imports
  remain available. No additional inter-crate dependencies were introduced.
- Local requires `toml` only for its CAS lock test. Web requires `base64` directly only on Windows.
  Other dependencies can still build these packages transitively.
- The SSE parser scans incoming chunks once for line endings and retains only the incomplete
  line. Test with a long line split into bytes and with many complete lines in a single chunk.
- Session search takes only the placement title and environment before releasing the lock.
  It uses the same title fallback as the session list without reading request books or model
  capabilities for every live session. Compare identical session collections with and without
  custom titles. Verify archive filters, environment boundaries and opt-in for imported sessions.

## Remaining candidates

- A separate PR is addressing model inventory refresh. At the audit revision,
  `imperium-core/src/local/mod.rs` lists models and `Supervisor::launch` in
  `imperium-local/src/supervisor/sizing.rs` can resolve each model again through the linear
  scan in `residents.rs`. Compare refresh times across inventory sizes and check concurrent
  changes to resident models when reviewing that work.
- The CLI uses Engine for Auto evaluation and for redacting MCP results. Any extraction must
  retain both paths. Measure rebuilds after a change isolated to the engine before splitting.
- Core environment and worktree paths duplicate `imperium_tools::plain_path`. Preserve the
  Windows UNC exception when moving them. Docker size and capability parsers overlap between
  Local and Tools. Moving both into Limits would introduce JSON parsing in the launcher crate.
  Keep that dependency out until a consumer needs it there.
