# Performance review guide

Role: shared. Lane: core. Load when: reviewing code for performance, optimising a hot path, or writing code for a performance-sensitive workload, including an application cache.

Load under the [coding standards loading rule](SKILL.md#apply-these-rules). This guide is cross-language; each [language guide](languages/README.md) lists that language's specific wins. Measurement and tuning work itself (benchmarks, load tests, profiling, regressions) also follows skill `doctrine:operations` ([performance procedure](../operations/performance.md)).

## Principles

- Correctness and clarity come first. An optimisation that reduces correctness, safety or clarity needs a measured benefit on a path that matters; otherwise it is a regression.
- Measure before and after with a profiler or benchmark on representative input, and report both numbers with the tool and input used. A claimed speed-up without a measurement is a hypothesis.
- Fix the algorithm and the data access pattern before micro-tuning. A complexity change usually dwarfs every constant-factor trick.
- Premature micro-optimisation is a non-finding unless the code is on a hot path (a measured or obviously dominant cost: inner loops, per-request or per-frame code, per-row code over large data).
- Prefer the idiomatic fast form when it is equally clear (for example a hash-set lookup over a linear search for repeated membership checks); that costs nothing and needs no measurement.

## General wins

Each item reads "prefer X over Y because Z".

- **Complexity first**: prefer a hash map or set lookup (O(1) average) over a linear search inside a loop (O(n²) overall); prefer sorting once plus binary search or a merge over repeated scans.
- **Measure**: prefer a sampling profiler on a realistic run over guessing; it shows where time goes, including in libraries.
- **Allocation reduction**: prefer preallocating with a known capacity, reusing buffers and pooling hot objects over allocating per iteration, because allocation and garbage collection or freeing often dominate tight loops.
- **Cache locality and data layout**: prefer contiguous arrays over linked structures and pointer chasing; prefer struct of arrays over array of structs when a loop reads few fields of many items, because the cache loads only bytes that are used ([data-oriented guide](patterns/data-oriented.md)).
- **Batching I/O**: prefer buffered reads and writes and batched network or database calls over one call per item, because per-call latency and syscalls dominate small operations.
- **N+1 queries**: prefer a join, an `IN (...)` batch or the ORM's eager loading over one query per row of a parent result.
- **Streaming**: prefer streaming or chunked processing over loading whole files or result sets into memory, because memory then stays bounded and work starts sooner.
- **Concurrency vs parallelism**: prefer asynchronous I/O or a bounded thread pool for I/O-bound work and processes or native threads across cores for CPU-bound work; neither helps the other kind, and unbounded concurrency causes contention and memory spikes.
- **Lazy evaluation**: prefer lazy iterators or generators when only part of a sequence is consumed; prefer eager materialisation when the sequence is reused, because re-running a lazy chain repeats its work.
- **Memoisation**: prefer caching a pure, expensive, repeatedly called function with bounded size and a clear invalidation rule over recomputing; an unbounded cache is a memory leak.
- **String building**: prefer a builder, join or buffer over repeated concatenation in a loop, which is quadratic in many languages; the language guides note runtimes that optimise concatenation (such as JavaScript and PHP), where a change needs a measurement.
- **Regex precompilation**: prefer compiling a regular expression once outside the loop over compiling per call; prefer plain string operations when no pattern is needed.
- **Zero-copy**: prefer views, slices, borrowed references and memory mapping over copying buffers you only read.
- **Serialisation**: prefer passing in-process data structures over encoding and decoding them between layers; prefer a binary or columnar format over text for large or hot data exchange.
- **Hoisting**: prefer computing loop-invariant values, lookups and conversions once before the loop over repeating them per iteration.
- **Fast paths for common cases**: prefer early returns for the common cheap case over running the general path for every input.
- **Vectorised and native libraries**: prefer a well-tested library routine (BLAS, a vectorised dataframe operation, a database aggregate) over a hand-written loop in a slow interpreter.
- **Contention**: prefer sharding, per-thread accumulation and message passing over one hot lock or atomic shared by all threads.

## Workloads

### Web request handlers

- Keep per-request work constant: parse configuration, compile templates and regexes, and build clients at startup, not per request.
- Reuse connections through pools (HTTP clients, database pools) sized to downstream limits.
- Never block the event loop or request thread with CPU-heavy work or synchronous I/O; offload to a worker or queue.
- Eliminate N+1 queries; select only needed columns; paginate with keyset pagination over large offsets.
- Cache with explicit keys, time-to-live and invalidation; use HTTP caching headers (`ETag`, `Cache-Control`) for cacheable responses.
- Compress large responses and stream big payloads; set timeouts on every outbound call.

### File-derived results

For a measured transformation such as summarizing a CSV, use the application's bounded cache.

1. Hash exact input bytes in bounded chunks. If the input can change, hash an immutable snapshot or spool the stream to a private temporary file. On a miss, process the same snapshot. Stop on input errors and discard the temporary file.
2. Key by operation, digest, processing version, and any result-changing options. Include the required access scope. Validate the entry against that identity and the result schema. Use a payload checksum if damaged bytes may still decode.
3. On an invalid entry, record the failure class and recompute. Publish only complete results with the store's atomic write. For files, stage a separate temporary file per writer in the destination directory, validate it, then replace the target. Report write failures and keep prior bytes, serving them only if they validate for the requested key.

Test a CSV summary. A copy of the same bytes gives the same key and a verified hit. An edit with the same path and length or a parser-version change gives a miss. A truncated entry causes a miss and recompute. The reader never serves the damaged result and returns the source error if recomputation fails.

### Redis-backed application caches

Use these choices where Redis already serves the application. Use strings for serialized results, hashes for fields sharing a lifetime, and sorted sets for score-ordered lookup.

1. If subsequent readers must see committed updates, advance the generation in the same source transaction. Read the current generation from the authoritative source. Include scope, object ID, and generation in the cache key, and bind each fill to the generation of its source snapshot.
2. On a miss or malformed entry, load the authoritative value and generation together. For a string use `SET key value EX seconds` to couple the fill and expiry, using positive whole seconds from the freshness budget. If Redis is unavailable, fall back to the source under the application's outage policy and surface a source error if a fresh read cannot complete.
3. Eviction or deletion reclaims space. Pub/Sub can prompt local eviction, but disconnected subscribers miss messages. Keep the authoritative generation check when freshness is required. A delayed fill can repopulate a key after deletion, so deletion alone cannot enforce freshness.

In the owning application's Redis test adapter, a reader A pauses with revision 7. Commit revision 8, then resume A. A fills revision 7 and a later read only looks up revision 8. Repeat with an unversioned key deleted at commit. A repopulates it with revision 7 and the next read serves revision 7. Then disconnect a subscriber during commit. A fresh revision still selects the current key and the old key expires. If the source write fails, later reads still use the last committed generation.

For an existing fixed-window rate counter, key by subject and window. Start with the counter absent and use one server-side script for the increment and first expiry. Check that interruption after sending the request cannot leave a counter without expiry. Follow the application's outage policy and account for retries with unknown outcomes.

### Swift file-backed caches

Give the snapshot a single actor owner under the [Swift conventions](languages/swift.md#conventions). Coordinate separately if another process can write the file.

1. Record a task and its token before the first suspension. Concurrent first callers share that task. On resumption, install the verified snapshot only if the token still owns the load. On error, clear the loading state for that token and report the error so the next call can retry. Initialize empty only for confirmed absence under the application's contract.
2. After initialization, use a bounded serial write queue. Derive each candidate from the last committed snapshot at its turn. Stage and validate off the UI thread, including a commit ID in the candidate. Perform atomic replacement on the same volume, then publish the new in-memory snapshot before releasing the write slot.
3. When replacing committed A with candidate B, a confirmed failure keeps A. Discard the stage and report the error. If acknowledgement is lost at the commit boundary, keep the write slot until file I/O has settled, then reopen and verify the destination. Adopt verified B as committed, or retain verified A and report B as uncommitted. Only then release the slot. If neither verifies, hold the queue and surface a recovery error. Atomic visibility alone gives no power-loss durability guarantee.

In the Swift test driver, pause the disk load for two first reads. Verify one disk load and the same verified snapshot for both. As a negative control, record ownership after suspension and observe a second disk load. Inject a decode error, repair the file, and check a later call can load it.

Queue A and B while A stages and verify commit order. With A committed and B staged, fail the replacement call for B and reopen the file. Memory and the reopened file both still show A. Then drop the acknowledgement for B after replacement and queue C during reconciliation. Verify that C waits, C derives its candidate from B, and there is no second replacement for B. If the destination fails verification, check that C stays blocked and the driver receives a recovery error.

### Data processing and ETL

- Push filters and aggregations down to the source (database, columnar file reader) before transferring data.
- Process in chunks or streams with bounded memory; prefer columnar formats (Parquet, Arrow) for analytical data and select only needed columns.
- Use vectorised dataframe operations over row-by-row loops; avoid repeated appends to dataframes.
- Make steps idempotent and incremental (process only new partitions) rather than reprocessing everything.
- Parallelise across partitions, not within tiny records; batch writes.

### Numeric and machine learning

- Vectorise with array libraries; keep data in contiguous, correctly typed arrays and avoid round trips between native arrays and interpreter objects.
- Use the right precision (float32 or mixed precision where accuracy allows) and keep data on the accelerator; minimise host-device transfers.
- Batch inputs to saturate hardware; feed training with an asynchronous data loader so compute does not wait for I/O.
- Call tuned libraries (BLAS, LAPACK, cuDNN, FFT) instead of writing kernels; compile or JIT hot functions where the framework supports it.
- Check numerical stability when optimising: fused or reordered operations can change results.

### CLI tools

- Keep startup fast: lazy-load heavy modules or features, avoid network calls at startup, and avoid scanning large trees unless asked.
- Stream input and output; buffer stdout writes and flush once; handle broken pipes.
- Use parallelism for independent files, bounded by core count.

### UI rendering

- Avoid unnecessary re-renders: stable keys and identities, memoised derived data, and fine-grained state.
- Virtualise long lists; lazy-load images and routes; split bundles.
- Keep the main or UI thread free: move parsing, crypto and heavy computation to workers or background threads.
- Animate compositor-friendly properties and avoid layout thrashing (interleaved reads and writes of layout).

### Retained memory

Use the [retained-memory procedure](../operations/performance.md#retained-memory) to trace live references and verify lifetime fixes.

### Databases and queries

- Read the query plan (`EXPLAIN` or the engine's equivalent) for slow or new queries; add indexes that match filter and sort columns, and drop unused ones that slow writes.
- Write sargable predicates (no function on the indexed column); avoid `SELECT *`; batch inserts and updates.
- Keep transactions short; choose the weakest isolation that is correct; avoid long-held locks and lock escalation.
- Denormalise or add materialised views only for measured read paths, with a refresh plan.
- See the [SQL guide](languages/sql.md) for dialect notes.

### Concurrency and async servers

- Bound queues, worker pools and in-flight requests; apply backpressure instead of buffering without limit.
- Avoid holding locks across I/O or awaits; keep critical sections short.
- Prefer immutable shared data or message passing over shared mutable state; measure contention before adding locks.
- Propagate cancellation and timeouts so abandoned work stops.

### Embedded and real-time

- Avoid dynamic allocation after initialisation; use static or pool allocation with known bounds.
- Bound worst-case execution time: no unbounded loops, recursion or blocking calls in interrupt handlers or real-time tasks.
- Prefer fixed-point or single precision where the hardware lacks double-precision units; use DMA for bulk transfers.
- Minimise interrupt latency and critical sections; measure with hardware timers or trace tools, not wall-clock guesses.

### Games and graphics

- Keep a per-frame budget (for example 16.6 ms at 60 Hz) and profile per frame, not on average.
- Avoid per-frame allocation; pool objects; lay out hot component data contiguously (entity-component-system).
- Reduce draw calls with batching and instancing; cull invisible objects; use level of detail.
- Move parallel work to the GPU or job systems; keep CPU-GPU synchronisation points rare.

## Review findings

<a id="review-findings"></a>Report each performance finding with its location, the cost (measured, or the obvious complexity or I/O pattern), the input size or path where it matters, the smallest fix, and how to verify it. Rank findings by measured or obvious impact, highest first.

- **Can change acceptance**: worse asymptotic complexity on unbounded or large input, N+1 queries or per-item I/O on a request or batch path, unbounded memory growth or loading unbounded data into memory, blocking calls on an event loop or UI thread, and a measured regression on a hot path.
- **Improvement pass**: constant-factor and micro-optimisations on a hot path with no measurement yet, and idiomatic fast forms; route them to the improvement pass ([critic rounds](../review-gates/critic-rounds.md#improvement-rounds)), never present them as defects.
- **Non-finding**: micro-optimisations off the hot path, and any change that trades clarity or correctness for an unmeasured gain.
