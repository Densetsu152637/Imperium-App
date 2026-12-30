# Rust build and reuse audit

## Hosted baseline for Rust shard 1

Five pull requests each recorded a cache miss on Linux and Windows. Times are in seconds,
shown as the median (minimum–maximum) for five jobs per OS. The trees and test counts differ,
so these observations describe the spread across jobs and cannot establish a speedup.

| Runner | Cargo build before nextest | Nextest execution | Whole job |
| --- | ---: | ---: | ---: |
| Linux | 474 (359–612) | 519 (424–753) | 1,923 (1,463–2,550) |
| Windows | 792 (662–1,009) | 872 (706–1,088) | 2,965 (2,511–3,750) |

- Linux jobs by pull request — [#903](https://github.com/Densetsu152637/Imperium-App/actions/runs/52492055647/job/162404046325),
  [#904](https://github.com/Densetsu152637/Imperium-App/actions/runs/52486696361/job/162382464004),
  [#906](https://github.com/Densetsu152637/Imperium-App/actions/runs/52480728974/job/162357580402),
  [#907](https://github.com/Densetsu152637/Imperium-App/actions/runs/52486377983/job/162380948836),
  [#908](https://github.com/Densetsu152637/Imperium-App/actions/runs/52486388256/job/162378014946).
- Windows jobs by pull request — [#903](https://github.com/Densetsu152637/Imperium-App/actions/runs/52492055647/job/162404046315),
  [#904](https://github.com/Densetsu152637/Imperium-App/actions/runs/52486696361/job/162382464008),
  [#906](https://github.com/Densetsu152637/Imperium-App/actions/runs/52480728974/job/162357580342),
  [#907](https://github.com/Densetsu152637/Imperium-App/actions/runs/52486377983/job/162380948877),
  [#908](https://github.com/Densetsu152637/Imperium-App/actions/runs/52486388256/job/162378014864).

Whole-job duration runs from job start to finish. It includes setup and the other shard 1
stages. Queue time is separate.

## Where to measure

Start with the slowest required job. At `a0803022d`, Core and Engine accounted for 313,040 of
675,321 physical Rust lines under workspace members’ `src` directories, including comments and
inline tests. Compare their measured build times with those of smaller crates that have many
dependents.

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

## Which changes can trigger rebuilds

At `dacc48396`, the [workspace](../../Cargo.toml) has 39 members and 121 internal dependency edges.
For each member, read normal and build dependencies across all target tables, resolve package
aliases and count each workspace dependency once. Exclude development dependencies. Follow
these edges in reverse and count each reachable crate once, including direct dependents.

| Crate | Direct dependents | All dependents |
| --- | ---: | ---: |
| API | 16 | 23 |
| Workflow | 4 | 17 |
| Policy | 8 | 16 |
| Engine | 2 | 3 |
| Core | 1 | 1 |

Within Policy, only [the packs module](../../crates/imperium-policy/src/packs.rs) imports
Workflow. A default-on `packs` feature alone would leave this dependency in workspace builds
where any consumer enables it. Cargo unifies the requested features for Policy.

One design to measure would move shared Policy code into a separate crate without Workflow.
The existing Policy crate would re-export that code and keep packs. If Config, Media, Sandbox,
Tools and Web depended directly on the new crate, Workflow's dependents would fall from 17
to 5 in this graph (Policy, Engine, Core, CLI and the phone harness). That count does not
predict how many crates Cargo will rebuild on a specific target.

Keep the current structure until a prototype shows a repeatable gain for edits to Workflow.
Preserve public imports and type identities. Update the [Kani proof paths](../../.github/workflows/kani.yml),
[fuzz target](../../crates/imperium-policy/fuzz/fuzz_targets/screen.rs),
[golden test fixtures](../../crates/imperium-policy/src/golden_tests.rs) and
[CI path filters](../../scripts/ci/detect.sh) together so the same checks still run.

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
- [Local model listings](../../crates/imperium-core/src/local/mod.rs) now take one
  [inventory snapshot](../../crates/imperium-local/src/supervisor/inventory.rs) of the catalog,
  resident models and memory budget. Each row uses one sized launch for idle and live placement.
  A rescan leaves the captured rows and draft choices intact. Placement estimates include
  memory held by recovering servers except when estimating a replacement for that same server.
  Measure refresh time across catalog sizes to quantify the effect.

## Remaining candidates

- The CLI uses Engine for Auto evaluation and for redacting MCP results. Any extraction must
  retain both paths. Measure rebuilds after a change isolated to the engine before splitting.
- Core environment and worktree paths duplicate `imperium_tools::plain_path`. Preserve the
  Windows UNC exception when moving them. Docker size and capability parsers overlap between
  Local and Tools. Moving both into Limits would introduce JSON parsing in the launcher crate.
  Keep that dependency out until a consumer needs it there.
