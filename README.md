# rdb - a small relational database engine in Rust

[![CI](https://github.com/LakshmirajSunilSawant/rdb/actions/workflows/ci.yml/badge.svg)](https://github.com/LakshmirajSunilSawant/rdb/actions/workflows/ci.yml)

Single-node, one database per file. SQL subset (joins, subqueries, CTEs, views, window functions), B+ tree storage on 8 KB pages,
write-ahead log with crash recovery, snapshot isolation, cost-based planner, command-line shell.
No third-party dependencies in the engine (SQLite appears only in the `bench/` harness, as the reference).

## Demo

`examples/demo.sql` run through the shell (`rdb demo.db < examples/demo.sql`); this is the program's real output:

```
(3 rows affected)
(5 rows affected)
name        | people | avg_salary
------------+--------+-----------
engineering | 2      | 107.5
operations  | 2      | 79.0
hr          | 1      | 60.0
(3 rows)
name
----
ann
bob
di
(3 rows)
(2 rows affected)
inside_txn
----------
3
(1 row)
after_rollback
--------------
5
(1 row)
constraint failed: UNIQUE constraint failed: dept.name
(2 rows affected)
plan                                       
-------------------------------------------
PROJECT name
  SCAN emp (~2 rows) [reads 2 of 4 columns]
    filter: dept_id = 2
(3 rows)
plan                                                     
---------------------------------------------------------
PROJECT name
  HASH INNER JOIN ON dept_id = id (build right) (~5 rows)
    SCAN emp AS e (~5 rows) [reads 2 of 4 columns]
    SCAN dept AS d (~1 rows)
      filter: name = 'hr'
(5 rows)
integrity_check
---------------
ok
(1 row)
```

How it works inside (a commit, a crash recovery, snapshot isolation, trade-offs, and a self-test): [docs/HOW_IT_WORKS.md](docs/HOW_IT_WORKS.md).

```
rdb mydb.db                    interactive shell      (.help lists the debug commands)
rdb mydb.db -c "SELECT 1"      one-shot
cargo test --release           everything below except the long gate runs
```

## Layers (each talks only to the one below)

| layer | file | notes |
|---|---|---|
| shell | `src/main.rs`, `src/debug.rs` | `.check` `.pages` `.page` `.tree` `.wal` `.stats` `.checkpoint` |
| parser | `src/parser.rs`, `src/ast.rs` | hand-written; unsupported syntax is rejected with the byte position |
| planner | `src/plan.rs` | binding, predicate pushdown, scan / PK / index choice by cost, join order + strategy, column pruning, EXPLAIN |
| executor | `src/exec.rs`, `src/expr.rs` | pull-based iterators: scan, filter, project, sort, limit, distinct, hash aggregate, nested-loop / hash / index-nested-loop joins |
| catalog + MVCC rows | `src/catalog.rs`, `src/table.rs`, `src/db.rs` | schemas and statistics in a system B+ tree; every row version is its own entry |
| B+ tree | `src/btree.rs` | slotted pages, overflow chains, split / merge / redistribute, leaf chain, structural `check()` |
| pager + cache | `src/pager.rs`, `src/page.rs`, `src/crc.rs` | 8 KB pages, CRC32C verified on every disk read, LRU with pinning, free list, undo journal |
| WAL + recovery | `src/wal.rs`, `src/recovery.rs` | full before/after page images with LSN and CRC, group commit, redo/undo, checkpoint |
| file I/O | `src/io.rs` | real files, plus a simulated disk that loses or tears un-fsynced writes (used by the crash tests) |

## On-disk format

* **Page**: 8192 bytes. 32-byte header: type(1) flags(1) free-pointer(2) CRC32C(4) LSN(8) next/sibling(4) slot-count(2) fragmented-bytes(2) reserved. Slot array grows up from the header, cells grow down from the end.
* **Table**: B+ tree keyed by `enc(primary key) ++ BE(!xmin)`; value = flags + row. Keys use an order-preserving encoding (ints, reals, text, blobs, composite keys). Tables without a primary key get a hidden `rowid`.
* **Index**: its own B+ tree, key `enc(columns) ++ enc(pk)`, updated in the same transaction as the table.
* **WAL record**: `[len][CRC32C][lsn][txid][kind]` + for page records the page id, optional before-image and the after-image. Kinds: PAGE, COMMIT, ABORT_DONE.

## Guarantees and how they are enforced

| invariant | mechanism |
|---|---|
| a committed row is never lost | commit = WAL records + COMMIT record fsynced (group commit); recovery redoes every committed transaction |
| an uncommitted row is never visible after recovery | recovery undoes losers from before-images; rolled-back transactions log compensation records |
| no dirty page reaches the data file before its WAL record is durable | `Pager::write_to_disk` syncs the WAL to the page LSN first (asserted in debug builds) |
| every page read verifies its checksum | `load_from_disk`; `.check` scans the whole file |

**Isolation.** Snapshot isolation: a reader sees the database as of its first statement (or `BEGIN`) and never blocks the single writer. Old row versions are kept until no open snapshot needs them (`VACUUM`, and autovacuum after enough updates/deletes). A second writer waits `busy_timeout` for the writer slot and is then aborted; a write-write conflict aborts the later transaction (first committer wins). **Write skew is allowed** (it is a known snapshot-isolation anomaly); `tests/concurrency.rs::snapshot_isolation_allows_write_skew` demonstrates it. DDL is not versioned and requires that no other transaction is open.

## SQL supported

`CREATE TABLE` / `CREATE [UNIQUE] INDEX` / `CREATE VIEW` / `DROP`, `INSERT` (`VALUES` or `SELECT`), `SELECT` with `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT/OFFSET`, `DISTINCT`, inner / left / right / full / cross joins, aggregates `COUNT SUM AVG MIN MAX` (+ `DISTINCT`), `UPDATE`, `DELETE`, `BEGIN/COMMIT/ROLLBACK`, `?` parameters with prepared statements, `EXPLAIN`, `ANALYZE`, `VACUUM`, `PRAGMA integrity_check` and `PRAGMA table_info(t)`.

Beyond the PRD's core scope (each of these is checked against SQLite, see Verification):
* **CTEs, subqueries in `FROM`, and views**: `WITH name [(cols)] AS (SELECT ..), ... SELECT ..`, `FROM (SELECT ..) AS t`, `CREATE VIEW v [(cols)] AS SELECT ..` / `DROP VIEW`. A CTE, derived table or view is computed once per statement run and its rows replace the scan of a placeholder table, so it joins, filters, aggregates and nests like any table. Views are stored (as SQL text) in the catalog, survive restarts, and are checked when created (unlike SQLite, a view over a missing table or with a wrong column list is rejected immediately). **`WITH RECURSIVE name [(cols)] AS (anchor UNION [ALL] step)`** is supported: the step reads the rows produced by the previous round and runs until it yields nothing (`UNION` also drops repeated rows, so graph walks terminate). A `LIMIT` inside the CTE, or an outer `SELECT .. FROM cte LIMIT n` that reads the rows unchanged (no `WHERE`, join, `ORDER BY` or aggregate), stops an endless recursion early; otherwise the recursion is refused after 100,000 rounds or 5,000,000 rows. `ORDER BY` / `OFFSET` inside a recursive CTE and several recursive terms are not supported. Not supported: writing through a view.
* **Subqueries**: `x IN (SELECT ..)`, `NOT IN`, scalar `(SELECT ..)`, `EXISTS` / `NOT EXISTS`, usable in `SELECT`, `WHERE`, `ORDER BY`, `UPDATE`/`DELETE`/`INSERT`. Uncorrelated ones are planned once and run once per statement execution. **Correlated** ones (they read a column of the enclosing query, one level up) are re-run for each distinct set of outer values and the result is remembered, so a low-cardinality correlation costs little; an index on the inner column is used for every probe. A subquery may read columns of any enclosing query, not only the nearest one: each query in between passes the value down as one of its own outer values.
* **Window functions**: `row_number rank dense_rank percent_rank cume_dist ntile lag lead first_value last_value` and `count sum avg min max` with `OVER (PARTITION BY .. ORDER BY ..)`, plus `nth_value`. Explicit frames are supported: `ROWS`, `RANGE` (with numeric offsets over one `ORDER BY` key) and `GROUPS`, written `UNBOUNDED PRECEDING`, `n PRECEDING`, `CURRENT ROW`, `n FOLLOWING`, `UNBOUNDED FOLLOWING`, alone or after `BETWEEN .. AND ..`; offsets may be `?` parameters. Without a frame the default applies (the whole partition without `ORDER BY`, otherwise start of partition through the last peer row). Named windows (`WINDOW w AS (..)`, `OVER w`, `OVER (w ORDER BY ..)`) work. A window function can sit next to `GROUP BY` / aggregates (`RANK() OVER (ORDER BY COUNT(*) DESC)`): the aggregate runs first, the window over its result rows. Not supported: `EXCLUDE` in a frame.
* **`RIGHT` and `FULL` joins** (`OUTER` optional), with hash and nested-loop execution that tracks unmatched rows. `NATURAL [LEFT|RIGHT|FULL] JOIN` and `JOIN .. USING (a, b)` are supported: the shared columns appear once in `SELECT *` (as `coalesce(left, right)` after a `RIGHT` / `FULL` join), and a bare reference to one means the left side.
* **`INSERT OR REPLACE` / `REPLACE INTO` / `INSERT OR IGNORE`**: a replace deletes the rows that hold the same primary key or unique-index key, an ignore skips the offending row (including a `NOT NULL` violation). `INSERT OR ABORT` (the default) undoes the whole statement; `INSERT OR FAIL` stops at the offending row but keeps the rows the statement already inserted; `INSERT OR ROLLBACK` fails the statement and rolls back the whole transaction.
* **`ALTER TABLE .. ADD [COLUMN]`** (nullable, or with a `DEFAULT`; rows written earlier read the default; no `PRIMARY KEY` / `UNIQUE` columns). `ALTER TABLE .. RENAME TO`, `.. RENAME [COLUMN] a TO b` and `.. DROP [COLUMN] a` also work, catalog only (nothing is rewritten): a dropped column stays in the stored rows as a hidden placeholder, and the name can be reused. `DROP COLUMN` refuses a primary-key column, a column used by an index or `UNIQUE` constraint, and the last column. Renaming a table or column does not rewrite views that mention it.
* **Set operations**: `UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT` (chained, with a trailing `ORDER BY` by output column name or position, and `LIMIT/OFFSET`).
* **`INSERT ... SELECT`** (the source is fully read before any row is written, so `INSERT INTO t SELECT .. FROM t` is safe).
* **`CAST(x AS INTEGER|REAL|TEXT|BLOB)`** with SQLite's conversion rules, and the functions `replace trim ltrim rtrim instr` (in addition to `abs length upper lower substr round coalesce ifnull nullif typeof min/max(a,b,..)`).
* Reals print with 15 significant digits exactly like SQLite (`0.1 + 0.2` shows `0.3`).

Types `INTEGER REAL TEXT BLOB BOOLEAN` (strict: no silent coercion), constraints `PRIMARY KEY UNIQUE NOT NULL DEFAULT`.

Not supported (rejected with a position-tagged error): triggers, foreign keys, `CHECK`, `EXCLUDE` in window frames, bare (non-grouped) columns in an aggregate query (SQLite allows them).

## Verification

| gate | how | result |
|---|---|---|
| pager: 1,000,000 raw pages round-trip with checksums | `RDB_GATE_PAGES=1000000 cargo test --release gate_raw` | pass |
| B+ tree: 1,000,000 random operations keep the tree valid | `RDB_GATE_OPS=1000000 cargo test --release gate_random` | pass |
| shared corpus matches SQLite | `tests/corpus/make_corpus.py` records SQLite's answers; `cargo test --test corpus` | 2,328 statements (indexes, ANALYZE, DML, subqueries, set operations, CAST, then CTEs, views, outer joins, window functions, correlated subqueries, `INSERT OR REPLACE`, `ALTER TABLE`, and in the last stage `USING` / `NATURAL` joins, `INSERT OR FAIL/ROLLBACK`, `ALTER` rename / drop, window frames and named windows, windows with `GROUP BY`, recursive CTEs, multi-level correlation), 0 differences |
| crash recovery, >= 10,000 kill points | `RDB_CRASH_POINTS=10000 cargo test --release --test crash random_kill` | pass (re-run on the final code, after every feature below was added): 10,000 kill points, 7,288 power losses inside the workload; recovery redid 196,471 pages and undid 637; 5,728 in-doubt commits resolved all-or-nothing; 0 lost commits, 0 visible uncommitted rows; every recovered file passed `verify()` |
| real process kills | `crashkill 150` (hard kill of a committing child process, restart, check) | pass (re-run on the final code): 150 kills, 0 lost commits, no partial transaction, `verify()` clean |
| snapshot isolation | `cargo test --test concurrency` | pass |
| differential fuzzing against SQLite, 1,000,000 random statements | `bench/` -> `fuzz --queries 250000 --seed S` (seeds 21-24) | pass: 1,000,000 statements (849,662 SELECTs), 0 result mismatches, 0 integrity problems; DML outcomes and row counts agreed throughout |
| ... and again after adding subqueries, set operations, `CAST`, new functions | `fuzz --queries 100000 --seed S` (seeds 31-34, plus 5) | pass: 430,000 more statements, 0 mismatches, 0 integrity problems |
| ... and again after the executor speed-up (reused row buffers, integer join keys, page-cache hashing) | `fuzz --queries 150000 --seed S` (seeds 41, 42, 51, 52, 53, 61) | pass: 900,000 more statements, 0 mismatches, 0 integrity problems |
| ... and again on the final code, with CTEs, views, windows, correlated subqueries and outer joins in the engine | `fuzz --queries 150000 --seed S` (seeds 71, 72, 73) | pass: 450,000 more statements, 0 mismatches, 0 integrity problems (at that time the fuzzer's generator did not emit the newer syntax; see the next rows) |
| ... and after the last SQL additions (`USING`/`NATURAL`, frames, named windows, windows over `GROUP BY`, recursive CTEs, `OR FAIL/ROLLBACK`, `ALTER` rename/drop, multi-level correlation), with the fuzzer's generator extended to emit all of that syntax (about 35% of its statements) | `fuzz --queries 60000 --seed S` (seeds 84, 85, 86; plus 30,000 on seed 83) | pass: 210,000 statements, of which 63,000+ used the newer syntax (46,000+ of those returned rows), 0 mismatches, 0 integrity problems |
| ... crash tests on that final code | `RDB_CRASH_POINTS=10000 .. random_kill`; `crashkill 150` | pass: 10,000 kill points (7,288 power losses inside the workload, 196,471 pages redone, 637 undone), 0 lost commits; 150 process kills, 0 lost commits, `verify()` clean |

How the tests work, what bugs they found and what they do not prove: [docs/TESTING.md](docs/TESTING.md). A guided tour of the code: [docs/HOW_IT_WORKS.md](docs/HOW_IT_WORKS.md).

The simulated crash disk drops, lands, or tears (at 512-byte sectors) every write that was not fsynced when the plug is pulled, then the engine restarts on the surviving bytes.

## Limits and honest caveats

* Reads share one page-cache lock (held for about a microsecond per operation); readers scale across threads, but it is not a lock-free design.
* `fsync` honesty depends on the disk. Drives that acknowledge flushes they have not performed would break the durability claim. The benchmark numbers below were produced on the hardware listed there.
* Statistics are only refreshed by `ANALYZE`; without them the planner uses cheap row-count hints and SQLite-like defaults.
* Hash aggregation and sorts are in memory.
* A CTE, FROM-subquery or view is computed in full, in memory, once per statement run; filters from the outer query are not pushed into it, so a view over a large table that the outer query filters down is slower than the same query written by hand.
* Correlated subqueries are not turned into joins: they run once per distinct outer value (results are remembered), so a correlation on a high-cardinality column is much slower than the equivalent join.
* Window functions read and sort their whole input in memory.

## Benchmarks against SQLite

`bench/` (a separate crate so the engine stays dependency-free) drives both engines in-process through their Rust APIs
on the same machine, same schema, same data. Build with `bench/build.ps1` (compiles SQLite 3.46.0 from source, so a 64-bit C compiler is needed);
run `bench.exe` (defaults: 1,000,000 rows, 60 s concurrent run) and `fuzz.exe --queries N --seed S`.

**Hardware:** Intel i7-13650HX (14 cores / 20 threads), 15.7 GB RAM, Samsung MZVLB256HBHQ NVMe SSD, Windows 11. Database files live in `%TEMP%`.
**SQLite settings:** defaults - rollback journal, `synchronous=FULL`, 2 MB page cache (WAL mode only in the concurrent-read workload, as the PRD specifies); the extra column gives SQLite a 64 MB cache, as large as rdb's.
**rdb settings:** one fsync per commit (group commit), 8,192-page (64 MB) cache.

| workload | rdb | SQLite (default) | SQLite (64 MB cache) | ratio | criterion | |
|---|---|---|---|---|---|---|
| bulk load, 1M rows in batches of 1,000 | 2.72 s | 2.64 s | 2.51 s | 1.03x slower | within 3x | PASS |
| point lookup, 100k random by PK (median) | 1.80 us | 21.3 us | 21.3 us | 0.08x | within 2x | PASS |
| range scan, 1% key range (10k rows) | 1.38 ms | 1.00 ms | 1.01 ms | 1.37x slower | within 2x | PASS |
| aggregate, GROUP BY 1,000 groups (COUNT, AVG) | 98.3 ms | 158.8 ms | 199.3 ms | 0.62x (rdb faster) | within 2x | PASS |
| join 100k x 1M, no index | 212.3 ms | 152.8 ms | - | 1.39x slower | within 3x | PASS |
| join 100k x 1M, index on the FK | 273.9 ms | 158.0 ms | - | 1.73x slower | within 3x | PASS |
| mixed OLTP, 8 threads, 70/20/10 (ops/s) | 28,385 | 1,349 | - | 21x faster | within 3x | PASS |
| concurrent reads, 8 readers + 1 writer, 60 s (reads/s) | 159,033 | 171,376 (WAL) | - | 1.08x slower | within 2x | PASS |

8 of 8 criteria met on the final code (after the query features below were added), in one full run made while the laptop was in a quiet phase (SQLite's own numbers match its quiet-phase numbers from the first version of this table, so the comparison is like for like).

**Re-checked after the last SQL additions.** Two more full runs on the final code passed 8 of 8, but the laptop was in different phases (absolute times differed 5-10x, and single ratios swung from 0.44x to 1.43x on concurrent reads and from 1.25x to 2.32x on bulk load), so the table above was not replaced. To check for a real regression the old commit (before the additions) and the new one were run alternately, three times each, on the two workloads whose ratio moved: bulk load averaged 2.31 s old vs 2.45 s new (about 6% slower, within the run-to-run spread), concurrent reads (20 s runs) 285k vs 297k reads/s old vs new (no difference). The other workloads' ratios stayed in their earlier ranges (range scan 1.23x-1.46x, aggregate 0.59x-0.63x, joins 0.96x-1.45x).

**What changed since the first version of this table.** An executor pass removed per-row allocation from the hot path: operators now fill a reused row buffer (`Op::next_into`), the table cursor decodes into flat storage, a global aggregate keeps one running state instead of hashing an empty key, a hash join on a single integer key uses an `i64` map, and the page cache uses a faster hasher with one lookup per cache hit. Allocations per scanned row fell from 1-3 to 0-2 (`COUNT(*)` 1.02 -> 0.02, `SELECT id` 2.02 -> 1.02). Ratios against SQLite in quiet-phase runs, before -> after: range scan 1.76x -> 1.37x slower; aggregate 0.94x -> 0.62x; joins 2.40x / 2.63x -> 1.39x / 1.73x slower; bulk load 1.02x -> 1.03x and concurrent reads 1.21x -> 1.08x slower (both unchanged within noise). Every change was re-checked against the SQLite corpus, the fuzzer, the 10,000 kill points and 150 process kills, and the whole run was repeated once more after the later query features (CTEs, views, windows, correlated subqueries, outer joins) were added: they did not slow these workloads.

Notes on reading these numbers honestly:
* On this machine SQLite's per-call latency is high (about 21 us per point lookup, and 170 us in slow phases) - Windows file-cache reads and its small default cache - so the point-lookup and mixed-OLTP ratios flatter rdb. The scan, join and aggregate rows are the meaningful comparison: rdb is about 1.3-1.7x slower than SQLite on scans and joins, faster on this aggregate, and roughly level on bulk load and concurrent reads.
* Run-to-run variance on this laptop is large: in a slow phase the same binary takes 2-5x longer in absolute time (SQLite included), and ratios shift by up to about 0.3. Re-run `bench.exe` to reproduce, and compare ratios only.
* The join "with index" row uses a hash join, and that is the right plan: forcing the index nested-loop plan (a temporary override, not shipped) took 4.6-4.8 s against 1.1-1.2 s for the hash join in the same phase, about 4x slower. That measurement was used to recalibrate the planner's index-join cost.
* Mixed OLTP: SQLite's default rollback-journal mode serialises writers and readers on file locks, which probably explains its low number (not investigated); this is not a claim that rdb is generally 15x faster.
* A custom thread-caching allocator was tried and did not help, so it is not included.

## What the fuzzer and tests found (and fixed)

* `0`, `0.0` and `-0.0` were distinct keys in DISTINCT / GROUP BY / hash joins (SQLite treats them as equal) - fuzzer.
* Old row versions were never reclaimed, so scans slowed as updates accumulated - fixed with autovacuum.
* A global-lock design made two concurrent readers 7x slower than one (8 KB page copy and a heap-allocating LRU under the pager lock) - profiling.
* Auto-assigned integer keys continued from deleted rows instead of restarting like SQLite - corpus.
