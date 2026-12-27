# Language guide: SQL

Role: shared. Lane: core. Load when: writing or reviewing SQL queries, schemas, migrations or stored procedures, or evaluating query plans, indexes or storage design.

## Paradigm

- Declarative, set-based queries with explicit joins, constraints and transactions, per the [language defaults](../conventions.md#language-defaults). Express the result set, not a row-by-row procedure; avoid cursors and loops where a set operation works.

## Conventions

- Keywords in one consistent case (upper case is common), `snake_case` identifiers, singular or plural table names consistently per the schema; explicit column lists; table aliases that read as names.
- Format and lint with SQLFluff configured for the dialect (`ansi`, `postgres`, `mysql`, `tsql`, `bigquery`, `snowflake`, `sqlite` and others).
- Explicit `JOIN ... ON` syntax, never comma joins; qualify columns in multi-table queries.
- Constraints in the schema: primary keys, foreign keys, `NOT NULL`, `CHECK` and unique constraints; the database enforces invariants, not only the application.
- Migrations: versioned, forward-only scripts in the project's migration tool; each one reviewable and reversible by a follow-up migration.

## Safety

- Always bind parameters; never build SQL by concatenating untrusted input. Identifiers that must vary come from an allow-list.
- `NULL` semantics: `= NULL` is never true (use `IS NULL`); `NOT IN` with a `NULL` in the subquery returns no rows (use `NOT EXISTS`).
- `UPDATE` and `DELETE` without a `WHERE` clause affect every row; review them explicitly.
- Long transactions hold locks and bloat logs; keep them short. Choose isolation levels deliberately and handle serialisation failures with retries.
- Schema changes on large tables can lock them; use the engine's online or concurrent options.

## Performance

- Prefer sargable predicates (`created_at >= :start`) over functions on indexed columns (`DATE(created_at) = :day`), because the index can then be used.
- Prefer indexes matching filter, join and sort columns (composite indexes with equality-filtered columns first, then range and sort columns), and covering indexes for hot reads; drop unused indexes that slow writes.
- Prefer selecting needed columns over `SELECT *`, because it reduces I/O and enables index-only scans.
- Prefer keyset (seek) pagination over large `OFFSET`, because offset scans and discards rows.
- Prefer `EXISTS` over `COUNT(*) > 0` for existence checks, and `UNION ALL` over `UNION` when duplicates are impossible or acceptable (no sort or hash step).
- Prefer set-based `INSERT ... SELECT`, multi-row `VALUES` or bulk loaders over row-by-row inserts.
- Prefer one query with a join or `IN` list over N+1 queries from the application.
- Prefer window functions over self-joins and correlated subqueries for running totals and rankings.
- Prefer reading the plan (`EXPLAIN`, `EXPLAIN ANALYZE`, or the engine's plan viewer) before and after a change.

## Workloads

- OLTP: short transactions, narrow indexes, avoid hot-row contention (counters, sequences) with sharding or batching.
- Reporting and analytics: pre-aggregate with materialised views or summary tables refreshed on a schedule; partition large fact tables by time.
- ETL: bulk load into staging, then set-based merge; disable or defer non-essential indexes during large loads only where safe.

### Dialect notes

- PostgreSQL: `INSERT ... ON CONFLICT` for upserts, `RETURNING`, `jsonb` with GIN indexes, `CREATE INDEX CONCURRENTLY`, `COPY` for bulk loads; since version 12, non-recursive, side-effect-free CTEs referenced once are inlined unless marked `MATERIALIZED`.
- MySQL and MariaDB: InnoDB clusters rows by primary key, so keep it short and increasing; `INSERT ... ON DUPLICATE KEY UPDATE`; beware implicit type conversion in comparisons, which disables indexes.
- SQL Server (T-SQL): `SET NOCOUNT ON` in procedures, `OFFSET ... FETCH` for paging, avoid `NOLOCK` as a performance fix (it reads uncommitted and inconsistent data), review `MERGE` for concurrency issues, watch parameter sniffing.
- SQLite: enable WAL mode for concurrent readers, wrap bulk writes in one transaction, enforce foreign keys with `PRAGMA foreign_keys = ON`, remember dynamic type affinity.
- Oracle: bind variables for plan reuse, `MERGE` for upserts, `FETCH FIRST n ROWS ONLY` for limits.
- BigQuery and Snowflake: cost and speed follow bytes scanned; filter on partition and clustering columns, select only needed columns, avoid `SELECT *`.

### PostgreSQL policies and time budgets

1. Review the table's row-level security settings, grants, and policies under the effective application roles. Match `USING` to rows each role can see or target and `WITH CHECK` to rows it can write. Verify table owner bypass, `FORCE ROW LEVEL SECURITY`, `BYPASSRLS`, and any privileged role used by the connection pool. In a tenant fixture, expect same-tenant reads and writes to succeed and cross-tenant reads to return no rows with cross-tenant inserts blocked.
2. Add pool maxima across service replicas, workers, and deployment overlap. Compare the total with usable database connection slots after reservations and other clients. Three instances capped at 20 use at most 60 connections within a budget of 80. A rollout with five instances exceeds that budget.
3. Check effective timeouts together. An illustrative 100 ms pool acquisition limit and 400 ms statement timeout can fit an 800 ms request with time left for response and cleanup. With a 300 ms lock timeout, if the statement spends 290 ms waiting for a lock and 20 ms on other work, 90 ms remain of the 400 ms statement budget. Check the entire transaction budget for multiple statements or retries. If there is unexpected policy access, unsafe isolation for the required consistency, or a budget overrun, hold the recommendation until the owner supplies corrected configuration and evidence.

### PostgreSQL access paths

Use the deployed version, schema, representative bind values and their frequency, and before/after plans from comparable data. Match the predicate and sort to an access method and operator class the deployed version supports.

| Query shape | Candidate and evidence |
| --- | --- |
| Equality filters, range, and ordered limit | B-tree. For `tenant_id = ...` and newest events after a cutoff, look for a composite index scan with the tenant and time in `Index Cond` and no separate sort. |
| `@>` on `jsonb` | GIN. Consider `jsonb_path_ops` for containment if every required operator is supported. Look for an index condition on the original predicate and compare heap work and rechecks. |
| `?` on `jsonb` | GIN with `jsonb_ops` for key existence. A `jsonb_path_ops` plan cannot establish coverage for this operator. |
| Overlap on a range column (`&&`) | GiST with the range operator class. Compare index conditions and any rechecks on overlapping ranges. |
| Time ranges over append-heavy data correlated with physical order | BRIN with a compatible min/max operator class. Check heap blocks read and rows removed by index recheck. Poor physical correlation may erase the benefit. |

Compare actual rows per loop with estimated rows, then compare total loops, buffers, sorts, and rechecks. Check fresh statistics, value skew and the actual bound predicate when estimates diverge materially. Record write and storage costs before recommending a new index. Prefer existing plan captures for review. `EXPLAIN ANALYZE` executes the statement, so use executing diagnostics only in an authorized test setting that can accept their effects.

Hypothetical PostgreSQL 16.4 capture on the same 2 million events, statistics and settings. The query filters on `payload @> $1`. The rare bind is `{"kind":"refund"}` and the common bind is `{"kind":"view"}`. The candidate adds a GIN index with `jsonb_path_ops`. Each listed scan ran once. Shared blocks are the scan's total hits plus reads, including its child nodes.

| Bind and plan | Scan | Estimated rows | Actual rows | Shared blocks |
| --- | --- | ---: | ---: | ---: |
| Rare, baseline | Seq Scan | 60 | 40 | 20,000 |
| Rare, candidate | Bitmap Heap Scan over GIN | 60 | 40 | 160 |
| Common, baseline | Seq Scan | 80,000 | 640,000 | 20,000 |
| Common, candidate | Seq Scan | 80,000 | 640,000 | 20,000 |

Keep the index candidate for the rare bind because it returns the same 40 rows and shared blocks fall from 20,000 to 160. Check the index condition and write cost before adoption. Hold the recommendation for the common bind because the optimizer scans the same blocks and underestimates matches eightfold. Check value skew and bind frequencies before recommending the index for the workload as a whole.

### ClickHouse storage and query evidence

1. Match the engine to row semantics and query shape. Start an append-only event design with `MergeTree`. For an existing aggregation design with stored aggregate states, check how `AggregatingMergeTree` states are merged at query time across parts. For tenant-scoped time windows, consider `ORDER BY (tenant_id, event_time)` and verify granule pruning for that workload and for representative time-only queries.
2. Review rows per insert, part creation and merge backlog together under the supplied ingestion rate. If frequent small inserts create more parts than merges can absorb, evaluate larger batches against the freshness budget. For comparable query windows and data, inspect the index analysis for parts and granules selected and the query log for `read_rows`, `read_bytes`, and elapsed time.
3. Check claimed savings with an identical group and time range before and after pre-aggregation. Include late arrivals and compare the result to raw aggregation at the same data cutoff. Record the observed freshness against the workload target. If the rollup returns partial totals or the lag exceeds the target, hold the recommendation and inspect state merging and ingestion timing.

Hypothetical dashboard query for one tenant over one day. With the new ordering, selected granules fall from 96 to 12 and the query log shows a reduction from 786,432 to 98,304 rows read. Keep the ordering candidate for this query. At the same cutoff, the rollup and raw query each count 12,480 events including late arrivals. A two-minute freshness lag fits the five-minute target, so keep the rollup candidate. If the rollup counts 12,470 events or is seven minutes behind, hold the rollup recommendation.

### MySQL index and online DDL evidence

1. Record the exact MySQL version and verify InnoDB for the affected table. Check the requested operation and table features against the version's supported algorithm and lock levels. Confirm the proposed index on representative binds with the chosen key, estimated and available actual rows, and whether the sort remains.
2. For an InnoDB release and table that support it, `ALGORITHM=INPLACE` with `LOCK=NONE` can constrain a secondary index addition. Require evidence that the requested combination is accepted in the target configuration. Explicit requirements expose unsupported requests instead of relying on an automatic fallback. Check metadata locks and long transactions because concurrent DML support still permits waits when acquiring a metadata lock.
3. Compare replication lag with the service freshness target, verify receiver and applier health, and check storage headroom for the operation. Record the observation window and pause criteria. A result from the wrong version, stale replica metrics, or a blocking transaction with no reviewed lock budget puts the recommendation on hold. Pass the evidence to [persistence planning](../../architecture/SKILL.md#contracts-and-persistence) and use the project's authorized database migration process. See *Engine evidence for DDL* in the [operations guide](../../operations/migrations.md) where available.

Hypothetical MySQL 8.0.36 InnoDB case. A secondary index on `(shop_id, created_at)` serves a shop's most recent orders. The representative plan selects the key and removes a sort. The supplied rehearsal accepts the requested algorithm and lock level with a 50 ms peak metadata lock wait against a 250 ms limit. Both replica threads are healthy and current lag is 2 s against a 5 s freshness target. With 28 GiB available against an 8 GiB estimate, advance to migration planning. A 9 s replication lag breaches the same target, so hold even with a usable index plan.

## Tooling

- `sqlfluff lint --dialect <dialect>` and `sqlfluff format`
- Migration linters where available (for example Squawk for PostgreSQL)
- Tests: pgTAP (PostgreSQL), tSQLt (SQL Server), or integration tests against a real engine in CI
- Plans and statistics: `EXPLAIN (ANALYZE, BUFFERS)` in PostgreSQL, `pg_stat_statements`, MySQL slow query log, SQL Server Query Store
