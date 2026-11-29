# rdb - a small relational database engine in Rust

[![CI](https://github.com/LakshmirajSunilSawant/rdb/actions/workflows/ci.yml/badge.svg)](https://github.com/LakshmirajSunilSawant/rdb/actions/workflows/ci.yml)

Single-node, one database per file. SQL subset, B+ tree storage on 8 KB pages, write-ahead log with
crash recovery, snapshot isolation, cost-based planner, command-line shell.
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

`CREATE TABLE` / `CREATE [UNIQUE] INDEX` / `DROP`, `INSERT` (`VALUES` or `SELECT`), `SELECT` with `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `LIMIT/OFFSET`, `DISTINCT`, inner / left / cross joins, aggregates `COUNT SUM AVG MIN MAX` (+ `DISTINCT`), `UPDATE`, `DELETE`, `BEGIN/COMMIT/ROLLBACK`, `?` parameters with prepared statements, `EXPLAIN`, `ANALYZE`, `VACUUM`, `PRAGMA integrity_check` and `PRAGMA table_info(t)`.

Beyond the PRD's core scope:
* **Subqueries**: `x IN (SELECT ..)`, `NOT IN`, scalar `(SELECT ..)`, `EXISTS` / `NOT EXISTS`, usable in `SELECT`, `WHERE`, `UPDATE`/`DELETE`/`INSERT`. They must be **uncorrelated**: each is planned once, run once per statement execution, and its result substituted. A reference to an outer column is rejected with "no such column".
* **Set operations**: `UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT` (chained, with a trailing `ORDER BY` by output column name or position, and `LIMIT/OFFSET`).
* **`INSERT ... SELECT`** (the source is fully read before any row is written, so `INSERT INTO t SELECT .. FROM t` is safe).
* **`CAST(x AS INTEGER|REAL|TEXT|BLOB)`** with SQLite's conversion rules, and the functions `replace trim ltrim rtrim instr` (in addition to `abs length upper lower substr round coalesce ifnull nullif typeof min/max(a,b,..)`).
* Reals print with 15 significant digits exactly like SQLite (`0.1 + 0.2` shows `0.3`).

Types `INTEGER REAL TEXT BLOB BOOLEAN` (strict: no silent coercion), constraints `PRIMARY KEY UNIQUE NOT NULL DEFAULT`.

Not supported (rejected with a position-tagged error): correlated subqueries, subqueries in `FROM`, views, CTEs, triggers, window functions, `RIGHT/FULL` joins, `ALTER`, `INSERT OR REPLACE`.

## Verification

| gate | how | result |
|---|---|---|
| pager: 1,000,000 raw pages round-trip with checksums | `RDB_GATE_PAGES=1000000 cargo test --release gate_raw` | pass |
| B+ tree: 1,000,000 random operations keep the tree valid | `RDB_GATE_OPS=1000000 cargo test --release gate_random` | pass |
| shared corpus matches SQLite | `tests/corpus/make_corpus.py` records SQLite's answers; `cargo test --test corpus` | 1,596 statements (indexes, ANALYZE, DML, subqueries, set operations, CAST), 0 differences |
| crash recovery, >= 10,000 kill points | `RDB_CRASH_POINTS=10000 cargo test --release --test crash random_kill` | pass (re-run after the executor and page-cache changes): 10,000 kill points, 7,288 power losses inside the workload; recovery redid 196,471 pages and undid 637; 5,728 in-doubt commits resolved all-or-nothing; 0 lost commits, 0 visible uncommitted rows; every recovered file passed `verify()` |
| real process kills | `crashkill 150` (hard kill of a committing child process, restart, check) | pass (re-run on the final code): 150 kills, 0 lost commits, no partial transaction, `verify()` clean |
| snapshot isolation | `cargo test --test concurrency` | pass |
| differential fuzzing against SQLite, 1,000,000 random statements | `bench/` -> `fuzz --queries 250000 --seed S` (seeds 21-24) | pass: 1,000,000 statements (849,662 SELECTs), 0 result mismatches, 0 integrity problems; DML outcomes and row counts agreed throughout |
| ... and again after adding subqueries, set operations, `CAST`, new functions | `fuzz --queries 100000 --seed S` (seeds 31-34, plus 5) | pass: 430,000 more statements, 0 mismatches, 0 integrity problems |
| ... and again after the executor speed-up (reused row buffers, integer join keys, page-cache hashing) | `fuzz --queries 150000 --seed S` (seeds 41, 42, 51, 52, 53, 61) | pass: 900,000 more statements, 0 mismatches, 0 integrity problems |

The simulated crash disk drops, lands, or tears (at 512-byte sectors) every write that was not fsynced when the plug is pulled, then the engine restarts on the surviving bytes.

## Limits and honest caveats

* Reads share one page-cache lock (held for about a microsecond per operation); readers scale across threads, but it is not a lock-free design.
* `fsync` honesty depends on the disk. Drives that acknowledge flushes they have not performed would break the durability claim. The benchmark numbers below were produced on the hardware listed there.
* Statistics are only refreshed by `ANALYZE`; without them the planner uses cheap row-count hints and SQLite-like defaults.
* Hash aggregation and sorts are in memory.

## Benchmarks against SQLite

`bench/` (a separate crate so the engine stays dependency-free) drives both engines in-process through their Rust APIs
on the same machine, same schema, same data. Build with `bench/build.ps1` (compiles SQLite 3.46.0 from source, so a 64-bit C compiler is needed);
run `bench.exe` (defaults: 1,000,000 rows, 60 s concurrent run) and `fuzz.exe --queries N --seed S`.

**Hardware:** Intel i7-13650HX (14 cores / 20 threads), 15.7 GB RAM, Samsung MZVLB256HBHQ NVMe SSD, Windows 11. Database files live in `%TEMP%`.
**SQLite settings:** defaults - rollback journal, `synchronous=FULL`, 2 MB page cache (WAL mode only in the concurrent-read workload, as the PRD specifies); the extra column gives SQLite a 64 MB cache, as large as rdb's.
**rdb settings:** one fsync per commit (group commit), 8,192-page (64 MB) cache.

| workload | rdb | SQLite (default) | SQLite (64 MB cache) | ratio | criterion | |
|---|---|---|---|---|---|---|
| bulk load, 1M rows in batches of 1,000 | 2.64 s | 2.16 s | 2.26 s | 1.22x slower | within 3x | PASS |
| point lookup, 100k random by PK (median) | 1.90 us | 22.0 us | 22.1 us | 0.09x | within 2x | PASS |
| range scan, 1% key range (10k rows) | 1.29 ms | 1.03 ms | 1.06 ms | 1.26x slower | within 2x | PASS |
| aggregate, GROUP BY 1,000 groups (COUNT, AVG) | 105.2 ms | 162.6 ms | 159.0 ms | 0.65x (rdb faster) | within 2x | PASS |
| join 100k x 1M, no index | 220.7 ms | 159.1 ms | - | 1.39x slower | within 3x | PASS |
| join 100k x 1M, index on the FK | 262.9 ms | 155.9 ms | - | 1.69x slower | within 3x | PASS |
| mixed OLTP, 8 threads, 70/20/10 (ops/s) | 28,943 | 1,966 | - | 14.7x faster | within 3x | PASS |
| concurrent reads, 8 readers + 1 writer, 60 s (reads/s) | 163,212 | 179,048 (WAL) | - | 1.10x slower | within 2x | PASS |

8 of 8 criteria met on the final code, in one full run made while the laptop was in a quiet phase (SQLite's own numbers match its quiet-phase numbers from the first version of this table, so the comparison is like for like).

**What changed since the first version of this table.** An executor pass removed per-row allocation from the hot path: operators now fill a reused row buffer (`Op::next_into`), the table cursor decodes into flat storage, a global aggregate keeps one running state instead of hashing an empty key, a hash join on a single integer key uses an `i64` map, and the page cache uses a faster hasher with one lookup per cache hit. Allocations per scanned row fell from 1-3 to 0-2 (`COUNT(*)` 1.02 -> 0.02, `SELECT id` 2.02 -> 1.02). Ratios against SQLite in quiet-phase runs, before -> after: range scan 1.76x -> 1.26x slower; aggregate 0.94x -> 0.65x; joins 2.40x / 2.63x -> 1.39x / 1.69x slower; bulk load 1.02x -> 1.22x slower and concurrent reads 1.21x -> 1.10x slower (both within run-to-run noise). Every change was re-checked against the SQLite corpus, 900,000 more fuzz statements (0 mismatches), the 10,000 kill points and 150 process kills.

Notes on reading these numbers honestly:
* On this machine SQLite's per-call latency is high (about 22 us per point lookup, and 170 us in slow phases) - Windows file-cache reads and its small default cache - so the point-lookup and mixed-OLTP ratios flatter rdb. The scan, join and aggregate rows are the meaningful comparison: rdb is about 1.3-1.7x slower than SQLite on scans and joins, faster on this aggregate, and roughly level on bulk load and concurrent reads.
* Run-to-run variance on this laptop is large: in a slow phase the same binary takes 2-5x longer in absolute time (SQLite included), and ratios shift by up to about 0.3. Re-run `bench.exe` to reproduce, and compare ratios only.
* The join "with index" row uses a hash join, and that is the right plan: forcing the index nested-loop plan (a temporary override, not shipped) took 4.6-4.8 s against 1.1-1.2 s for the hash join in the same phase, about 4x slower. That measurement was used to recalibrate the planner's index-join cost.
* Mixed OLTP: SQLite's default rollback-journal mode serialises writers and readers on file locks, which probably explains its low number (not investigated); this is not a claim that rdb is generally 15x faster.
* A custom thread-caching allocator was tried and did not help, so it is not included.

## What the fuzzer and tests found (and fixed)

* `0`, `0.0` and `-0.0` were distinct keys in DISTINCT / GROUP BY / hash joins (SQLite treats them as equal) - fuzzer.
* Old row versions were never reclaimed, so scans slowed as updates accumulated - fixed with autovacuum.
* A global-lock design made two concurrent readers 7x slower than one (8 KB page copy and a heap-allocating LRU under the pager lock) - profiling.
* Auto-assigned integer keys continued from deleted rows instead of restarting like SQLite - corpus.
