# How rdb works

A guided tour for reading the code. Two walkthroughs (a commit, and a crash recovery), the design
decisions behind them, and a self-test at the end. File and function names are real; open them as you read.

```
SQL text
  parser.rs  -> AST (ast.rs)
  plan.rs    -> Plan tree (access paths, join order, pruning)         [db.rs: compile()]
  exec.rs    -> pull-based operators (scan, join, aggregate, ...)
  table.rs   -> row versions (MVCC) + index entries on top of B+ trees
  btree.rs   -> B+ tree over pages
  pager.rs   -> 8 KB page cache, checksums, undo journal, write-ahead rule
  wal.rs     -> log records, group commit        recovery.rs -> redo/undo at startup
  io.rs      -> real files, or a simulated disk that loses/tears unsynced writes
```

## 1. Life of `INSERT INTO t VALUES (...)` (autocommit)

1. **`Connection::execute`** (`db.rs`) parses and compiles the statement (`compile`), then `run_compiled` -> `run_write`.
2. **`Shared::acquire_writer`** takes the single writer slot (waits up to `busy_timeout`, else the transaction is aborted
   with a conflict error) and assigns `txid = next_txid`. It calls **`Pager::begin_txn_as(txid)`**, which starts an
   *undo journal* (`Journal` in `pager.rs`).
3. **`exec_write`** evaluates the row, applies defaults / type checks (`build_insert_row`, `check_row`), then
   **`table::insert_row`**:
   * checks the primary key does not already exist (`latest`), checks unique indexes (`check_unique`);
   * writes the row as a *new version*: key = `enc(pk) ++ BE(!xmin)` into the table's B+ tree, plus one entry per index.
4. Every page change goes through **`Pager::write`** -> `insert` -> **`record_before`**: the first time a page is touched in
   the transaction its *before-image* is saved in the journal. That journal is what makes `ROLLBACK` possible.
5. **Commit** = `Shared::commit_writer(txid)`:
   * set the `last_committed` field in the meta page (it is just another page change);
   * **`Pager::commit_txn`**: for every journalled page append a WAL record (before-image + after-image) via
     `Wal::log_page`, then a COMMIT record (`Wal::log_commit`). Nothing is fsynced yet;
   * release the writer slot (the next writer may start now);
   * **`Wal::sync_to(commit_lsn)`**: the *group commit*. One caller becomes the leader and writes + fsyncs everything
     appended so far; callers whose records were already covered return immediately. Fewer fsyncs than commits;
   * publish `last_committed` (readers' snapshots can now include this transaction).
6. Dirty pages stay in the cache. They reach the data file later, by eviction or by a **checkpoint**.

**The write-ahead rule** is enforced in one place, `Pager::write_to_disk`: before any page is written to the data file,
`Wal::sync_to(page.lsn())` makes the log durable up to that page's LSN (a `debug_assert!` checks it).
If a page of a *still-running* transaction is evicted ("steal"), `write_to_disk` first logs it (before-image = the
journal's original) so recovery can undo it.

## 2. What happens after a crash

`Database::open_io` calls **`recovery::recover`** before the pager even opens the file:

1. **Analysis**: `Wal::read_all` reads records until the first torn or CRC-failing frame (that is the end of the log).
   A transaction with a COMMIT (or ABORT_DONE) record is a *winner*; any other transaction that logged pages is a *loser*.
2. **Redo**: for each winner's page record, in LSN order, write the *after-image* into the data file (full-page images,
   so replay is idempotent and fixes torn pages).
3. **Undo**: for each loser's page record, in *reverse* LSN order, write the *before-image* back.
4. Cut the data file to the page count stored in the meta page (drops pages allocated by losers), fsync.
5. `Wal::create` starts a fresh log whose LSNs continue after the old ones. Normal startup proceeds; `last_committed` is read
   back from the meta page.

Why it is correct, in one paragraph: a transaction is acknowledged only after its COMMIT record is fsynced, so every
acknowledged transaction is a winner and is redone. Because there is one writer at a time, transactions are serial, so
redoing winners and undoing losers in log order reconstructs exactly the committed state. A rolled-back transaction that
had already spilled pages to disk logs *compensation* records and an ABORT_DONE (`Pager::rollback_txn`), so recovery
treats it as a winner whose final state is the restored one.

**How this is tested**: `tests/crash.rs` runs a random workload on `io.rs`'s simulated disk. At a chosen I/O operation it
"pulls the plug": every write that was not fsynced is randomly kept, dropped, or torn at 512-byte sectors. The engine
restarts on the surviving bytes and the harness checks every acknowledged commit is present, nothing uncommitted is visible,
and `Database::verify()` (checksums, tree invariants, index<->table consistency, page leaks) passes. `src/bin/crashkill.rs`
does the same with a real OS process killed mid-commit.

## 3. Snapshot isolation without in-place updates

* Rows are never overwritten: an `UPDATE` writes a new version with the writer's `txid` as `xmin`; a `DELETE` writes a
  tombstone version. Versions of one row sort newest-first because the key suffix is `!xmin`.
* A reader has a snapshot number. It sees the newest version with `xmin <= snapshot` (or its own transaction's), and
  nothing newer. So readers never take locks and never block the writer (`table::visible_row`, `TableCursor`).
* **Write-write conflict** (first committer wins): before changing a row the writer compares the newest version's `xmin`
  with its snapshot; newer means someone committed in between -> `Error::Conflict`, the transaction aborts.
* **Write skew is allowed** (two transactions read the same data and update *different* rows). That is the textbook
  snapshot-isolation anomaly; `tests/concurrency.rs::snapshot_isolation_allows_write_skew` shows it.
* Old versions pile up, so **`vacuum_table`** keeps, per row, only the versions some open snapshot (or the newest state) can
  see. Autovacuum (`maybe_autovacuum`) runs it when enough rows have been updated or deleted.
* Index entries are `enc(columns) ++ enc(pk)` and are never versioned; an entry is *live* for a snapshot only if the
  visible row of that key recomputes to the same entry (so stale entries are harmless and vacuum removes them).

## 4. Planner and executor in brief

* `plan.rs` binds names to row slots, splits `WHERE` into conjuncts, and pushes them to scans. `choose_access` costs a full
  scan against the primary-key range and each index range, using `ANALYZE` statistics (distinct counts, equi-depth
  histograms) when present and SQLite-like defaults when not.
* Joins are left-deep; for up to four inner-joined tables every order is costed. Strategy per join: nested loop, hash join
  (build on the smaller side) or index nested loop.
* `prune_columns` tells each scan which columns the query reads, and rows decode only those.
* The executor is a Volcano model (`exec.rs`, `trait Op`): each operator's `next()` returns one row. The hot operators (scan, filter, project, aggregate, hash join) also implement `next_into(&mut row)`, which fills one reused buffer, so a scan allocates nothing per row beyond text values. Uncorrelated subqueries are run once per statement and substituted as literals (`resolve_subs` / `subst` in `db.rs`); see section 5 for the other query features.

## 5. Query features built on the planner

* **CTEs, FROM-subqueries, views.** The planner plans the inner SELECT, registers it as a *placeholder table* (`$d3`, with the inner query's column names) and plans the outer query as if that table existed. At run time the inner plan is executed once and every scan of the placeholder is replaced by a `Values` node holding the rows (`inline_tables` in `plan.rs`, `resolve_subs` in `db.rs`). A CTE named twice is computed once. A view is the same thing with the SQL text read from the catalog (`ViewDef`, catalog key `V`).
* **Correlated subqueries.** While a subquery is planned, any column that does not resolve in its own FROM but does in the enclosing query's schema is rewritten to a parameter `OUTER_BASE + k` and recorded. The subquery is then a `SubCorr` expression listing the outer expressions it reads. At run time `make_runner` (`db.rs`) turns it into a closure: given the outer values, substitute them for the parameters, run the plan, and remember the result per value tuple. Because the outer value becomes a literal in the plan, an index on the inner column is used as a normal key lookup.
* **Window functions.** The calls in the SELECT list / ORDER BY are replaced by hidden columns `$w0, $w1, ...` and a `Window` operator sits under the projection. It reads all rows, splits them into partitions, sorts each by the window's ORDER BY, finds peer groups (rows equal on the sort keys) and fills one column per call. Aggregates reuse the GROUP BY accumulator: with an ORDER BY the running value is read after each peer group, which is exactly the default `RANGE UNBOUNDED PRECEDING` frame. An explicit frame (`ROWS` / `RANGE` / `GROUPS`) is turned into a `[lo, hi)` position range per row of the sorted partition (`frame_ranges` in `exec.rs`; RANGE offsets binary-search a numeric sort key, NULL keys use their peer group); aggregates then rebuild the accumulator for that range, or just extend it when the start did not move. A window next to `GROUP BY` is planned by rewriting the query into a derived table that does the grouping (`windows_over_groups` in `plan.rs`) with the window and projection outside it. `WINDOW w AS (..)` definitions are merged into each call that names them (`resolve_window`).
* **RIGHT / FULL joins.** The hash and nested-loop joins keep a "matched" flag per build row; when the probe side is exhausted they emit the unmatched build rows padded with NULLs (and FULL also pads unmatched probe rows). With such a join in the chain the planner pushes no filter below any join, which is always correct.
* **INSERT OR REPLACE / IGNORE.** `conflicting_rows` (`table.rs`) finds the live rows that share the new row's primary key or a unique-index key; REPLACE tombstones them and inserts, IGNORE skips a row that raises a constraint error. Constraint checks all happen before the first write, so a skipped row leaves nothing behind.
* **ALTER TABLE.** Only the catalog entry changes. ADD COLUMN: stored rows are not rewritten, decoding a row that ends early fills the missing trailing columns with the column's DEFAULT (`decode_row_with`). RENAME TO re-keys the table and its indexes under the new name; RENAME COLUMN changes one name (indexes refer to column positions). DROP COLUMN turns the column into a hidden placeholder `$droppedN` (the same flag the implicit `rowid` uses), so old and new rows keep one width.
* **USING / NATURAL joins.** `desugar_using` (`plan.rs`) runs first on each SELECT: it builds the equality ON condition from the shared column names, expands `*` so each shared column appears once, and rewrites bare references to a shared column to the left side (or `coalesce` for RIGHT / FULL).
* **Recursive CTEs.** The anchor is planned as the subquery's plan; the step is planned with the CTE's own name bound to a second placeholder table. `run_recursive` (`db.rs`) runs the anchor, then repeatedly runs the step with that placeholder replaced by the previous round's rows, appending (and, for UNION, de-duplicating) until a round is empty. A LIMIT that provably cannot change the answer is passed in as a row cap so `LIMIT n` over an endless recursion ends.
* **Multi-level correlation.** `rewrite_outer` finds the nearest enclosing scope that has the column; `lift_outer` then adds it to every correlation list in between, so the middle subquery receives it as one of its own outer values and hands it to the innermost one.
* **INSERT OR FAIL / ROLLBACK.** Statements are atomic by default (a failure restores the statement's pages). FAIL ends the statement normally instead of rolling it back, keeping earlier rows (a failed row writes nothing because constraints are checked before the first write); ROLLBACK also rolls back the transaction.

## 6. Decisions and trade-offs worth being able to defend

| decision | why | cost |
|---|---|---|
| Full before/after page images in the WAL | trivially idempotent redo, fixes torn pages, undo needs no logic | large log (16 KB per changed page); a checkpoint truncates it |
| One writer at a time | no write-write interleaving; recovery is simple and provably correct | write throughput is one transaction at a time (group commit softens the fsync cost) |
| Versions as separate B+ tree entries | no in-place updates, so no reader locks; rollback = restore pages | space bloat until vacuum; every update writes a full new row |
| One global page-cache lock | simple, safe; held only about a microsecond per operation | the real scalability ceiling; cache misses do disk I/O under it |
| Correlated subqueries re-run per distinct outer value | general (any subquery shape works) and exactly SQLite's semantics; results are remembered per outer-value tuple and an inner index is used for each probe | no decorrelation into joins, so a correlation on a high-cardinality column runs the subquery once per value; the correlation lists must be kept in step with the scope stack (a view body planned inside a correlated subquery can only reach its nearest scope) |
| Simulated crash disk | thousands of crash points in seconds, with controlled torn writes | models write-cache loss, not every hardware behaviour (lying fsync) |

## 7. Self-test (answer without looking, then check)

1. Why can the same transaction appear twice for one page in the WAL, and why is that still correct?
2. What exactly makes a transaction durable? What is the *earliest* moment it may be reported committed?
3. A page of an uncommitted transaction was written to the data file, then the process crashed. Who restores it, and from what?
4. Why does recovery apply after-images in LSN order but before-images in *reverse* LSN order?
5. Why is redo idempotent here, and what would break if records held deltas instead of full pages?
6. Walk through `ROLLBACK` of a transaction that already had pages evicted. Why is ABORT_DONE needed?
7. How does a reader decide which version of a row to see? What if the newest version is a tombstone?
8. Two writers update the same row from the same snapshot. What happens to each, and where in the code?
9. Why does `DISTINCT` / `GROUP BY` encode integers as reals before hashing (`encode_key_value_norm`)?
10. Why can't a plain `Mutex` be used for the pager lock under many readers, and what did the change measure?
11. What does `Database::verify()` check that `Pager::integrity_check` (the raw per-page checksum scan it starts with) alone would miss?
12. Which results in the benchmark table are flattered by the environment, and why shouldn't you claim "faster than SQLite"?
13. What anomaly does snapshot isolation allow, and how would you prevent it (what would it cost)?
14. How does group commit reduce fsyncs without ever acknowledging an un-fsynced commit?
15. How can a CTE be used twice in one query, joined to itself, yet be computed once?
16. A correlated `EXISTS (SELECT 1 FROM b WHERE b.k = a.k)` over 100,000 outer rows with 50 distinct `k` values: how many times does the subquery run, and why does an index on `b.k` still matter?
17. Why does `rank() OVER (ORDER BY x)` give tied rows the same value, and how does a running `sum() OVER (ORDER BY x)` treat ties?
18. Why does the planner push no filters below the joins when a RIGHT or FULL join is present?

<details><summary>Answers</summary>

1. A transaction logs a page when it is evicted mid-transaction (steal) and again at commit. Both records carry the *original* before-image, so undo (reverse order) always ends at the original, and redo (forward order) ends at the latest after-image.
2. The COMMIT record being fsynced (`Wal::sync_to`). It may be reported only after that returns; publishing `last_committed` happens after it too.
3. Recovery's undo phase (`recovery::recover`): the loser's page record in the WAL holds the before-image, written back. The WAL record is guaranteed durable first by the write-ahead rule.
4. Redo rebuilds state forward; undo peels changes off in the opposite order, so the oldest before-image (the true original) is applied last.
5. A full image written twice gives the same bytes. With deltas, replaying twice would apply the change twice, so you would need per-page LSN checks and careful ordering.
6. `rollback_txn` restores pages from the journal, then logs compensation page records and ABORT_DONE. Without it, recovery would treat the transaction as a loser and undo it using before-images that could overwrite *later* committed changes to the same pages.
7. The first version (newest first) with `xmin <= snapshot` or equal to its own txid. If that version is a tombstone the row does not exist for that reader.
8. The first to commit wins. The second finds `latest.xmin > its snapshot` in `insert_row`/`update_row`/`delete_row` and returns `Error::Conflict`; `run_write` rolls the whole transaction back.
9. SQLite treats `1` and `1.0` (and `0.0`, `-0.0`) as equal in these operations; byte-wise keys would keep them apart. Found by the differential fuzzer.
10. Contended OS mutexes park the thread, costing far more than the ~1 us critical section. `sync.rs::Mu` spins first. With two readers, throughput went from 59k to 1.0M reads/s after also removing the 8 KB page copy and an allocating LRU.
11. Tree structure (key order, separators, depth), every index entry having a matching live row (and vice versa), overflow chains, page ownership (no leaks or double ownership), and the free list.
12. Point lookup and mixed OLTP: SQLite is unusually slow on this Windows machine (about 20 us per lookup; rollback-journal mode serialises threads), so those ratios flatter rdb. Scans and joins are about 1.3-1.7x slower than SQLite (they were 1.8-2.6x before the executor pass that stopped allocating a row per record).
13. Write skew. Serializable snapshot isolation (tracking read-write dependencies between concurrent transactions) would prevent it, at the cost of tracking reads and some extra aborts.
14. One leader fsyncs everything appended so far; each committer waits in `sync_to` until `durable_lsn >= its commit LSN`. Followers return only after a leader's fsync covered their records.
15. Every scan of the CTE's placeholder table is replaced by the same `Values` node (one `Arc` of the rows), computed once in `resolve_subs` before the main plan runs.
16. 50 times (results are remembered per distinct outer value). The index turns each of those 50 runs from a scan of `b` into a key lookup, because the outer value is substituted into the plan as a literal before it is planned for execution.
17. Rows that compare equal on the ORDER BY keys form a peer group and share a rank. The running aggregate is read after the whole peer group has been added, so tied rows get the same total (the default `RANGE` frame), not a per-row prefix sum.
18. A filter on the nullable side of an outer join cannot be applied before the join without changing which rows get NULL-padded (a pushed `WHERE r.x = 1` would turn the unmatched left rows into matches). Evaluating the WHERE after all joins is always right.

</details>
