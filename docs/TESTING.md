# How rdb is tested

A database makes two promises: **the answers are right**, and **committed data survives a crash**. Neither can be
checked by reading the code, so each gets its own oracle, and each oracle is run far past the point where a
human would write test cases by hand.

## 1. Are the answers right? SQLite is the oracle

SQLite is the most widely deployed SQL engine and its behaviour on the subset rdb implements is the reference.
rdb never has to guess what `NULL NOT IN (...)` or `0.1 + 0.2` should print; it has to agree with SQLite.

**The corpus** (`tests/corpus/`). `make_corpus.py` builds a few hundred SQL statements per feature area (core SQL,
joins / aggregates / indexes, subqueries and set operations, and two newer stages: CTEs, views, outer joins, window
functions, correlated subqueries, `INSERT OR REPLACE`, `ALTER TABLE`; then `USING` / `NATURAL` joins, `INSERT OR FAIL`
and `ROLLBACK`, `ALTER` rename and drop, window frames and named windows, windows with `GROUP BY`, recursive CTEs,
multi-level correlation: 2,328 statements in all). It runs them in Python's `sqlite3` and records
the results as `.expected` files, which are committed. `cargo test --test corpus` replays every statement through rdb
and fails on any difference, including *which* statements must be errors. The recorded answers make the test
deterministic and reproducible without SQLite installed.

**The differential fuzzer** (`bench/src/bin/fuzz.rs`). It generates random schemas, data and statements, runs each
against rdb and a real SQLite in-process, and compares every result row. Each SELECT is fully ordered, so rows are
compared one by one; floats compare with a tolerance of 1e-9. It also checks, after every run, that rdb's own
integrity check (`Database::verify`) passes. About a third of its statements use the newer syntax (`USING` / `NATURAL` / `RIGHT` / `FULL` joins, window frames and named windows, windows over `GROUP BY`, recursive CTEs, three-level correlated subqueries, `INSERT OR REPLACE / IGNORE / FAIL`). Seeds are recorded in the README so a run can be reproduced.

Every statement in the corpus and the fuzzer was therefore *accepted or rejected the same way* and *answered the
same way* by both engines. Where the two deliberately differ (rdb rejects a view over a missing table when it is
created; SQLite only complains when the view is used) the case is not in the corpus; it is asserted in rdb's own
tests instead, so the difference is documented rather than hidden.

## 2. Does committed data survive a crash? A disk that lies on purpose

Real power-loss testing needs hardware. rdb has a simulated disk instead (`src/io.rs`, `SimFile`): every write goes
to a buffer until `fsync`, and when the test "pulls the plug" at a chosen I/O operation, each unsynced write is
randomly **kept, dropped, or torn** at 512-byte sector boundaries. That is the behaviour the WAL and recovery code
have to survive, produced on demand and repeatably.

**The kill-point sweep** (`tests/crash.rs`). A random write workload (transactions of inserts, updates and deletes, some of them rolled back)
runs on the simulated disk next to a model of what must be true. For each of 10,000 kill points the engine
is restarted on whatever bytes survived, then:
* every transaction whose `COMMIT` had returned must be fully present (zero lost commits),
* nothing uncommitted may be visible, and the transaction in flight at the crash is all-or-nothing,
* a commit whose acknowledgement never reached the client ("in doubt") may land either way, but all-or-nothing,
* `Database::verify` must pass: every page checksum, B+ tree ordering and separator, every index entry matching a
  live row, no leaked or doubly-owned page.

The run prints what recovery actually did (pages redone, pages undone, in-doubt commits that survived vs rolled
back), so a passing run that never exercised undo would be visible.

**Real process kills** (`src/bin/crashkill.rs`). A child process commits in a loop and is killed with
`TerminateProcess` / `SIGKILL` at random moments; the parent reopens the file and checks no acknowledged row is
missing and no half-committed batch is visible. This exercises the real file system and `fsync`, but only at
process level: the OS cache survives a process kill, so it complements the simulated disk and does not replace it.

## 3. Concurrency

`tests/concurrency.rs` runs writers and readers together and checks snapshot isolation: a reader never sees part of
a transaction, a first-committer-wins conflict aborts the second writer, and write skew (a documented, allowed
anomaly of snapshot isolation) really does occur.

## 4. Bugs found along the way

* `0`, `0.0` and `-0.0` were distinct keys in `DISTINCT` / `GROUP BY` / hash joins (differential fuzzer).
* Old row versions were never reclaimed, so scans slowed as updates piled up (fuzzer runs; fixed with autovacuum).
* `NOT IN (empty subquery)` with a NULL operand returned NULL instead of true (corpus).
* Auto-assigned integer keys continued from deleted rows instead of restarting like SQLite (corpus).
* With the first design of the page-cache lock, two concurrent readers were 7x slower than one (profiling).
* The integrity check stopped at the first damaged page; it now reports every one (a regression test corrupts
  several pages).
* `INSERT .. SELECT` from a CTE, view or derived table read an unresolved placeholder table and failed with a
  "corruption" error: the insert path substituted subquery values but never replaced the placeholder scans (found
  by the recursive-CTE corpus cases).
* The crash harness had a model gap for autocommit statements that were in doubt at the crash, and the
  process-kill test assumed the first `CREATE TABLE` always committed before a kill. Both were tests that were
  too strict, not engine bugs; they were fixed by tightening the model (a table may be missing only if nothing was
  ever acknowledged).

## 5. What the tests do not prove

* **A disk that lies about `fsync`.** The simulated disk loses unsynced writes, but it assumes a synced write is
  durable. Hardware that acknowledges a flush it has not performed would defeat any database.
* **Performance claims beyond the machine measured.** The benchmark compares ratios to SQLite on one laptop whose
  speed varies several-fold between runs; see the README for how that is handled.
* **Semantics outside the corpus.** The fuzzer only generates queries inside the semantics both engines share.
  Behaviour SQLite does not have (rdb's strict types, for instance) is covered by rdb's own tests instead.
* **Where rdb deliberately differs from SQLite** and the corpus therefore leaves the case out: a window frame without
  `ORDER BY` (the row order is undefined), `RANGE` offsets over a text key, and non-grouped columns in an aggregate
  query (SQLite allows them, rdb rejects them).
* **Unsupported features** fail with a clear error and are listed in the README; the tests assert the errors.

## Reproducing

```
cargo test --release                                         # unit, SQL, corpus vs SQLite, crash sweeps (reduced), concurrency
RDB_CRASH_POINTS=10000 cargo test --release --test crash random_kill -- --nocapture
cargo run --release --bin crashkill -- 150
cd bench && ./build.ps1 --bin fuzz && ./target/release/fuzz --queries 150000 --seed 71
```
