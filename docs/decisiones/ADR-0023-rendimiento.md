# ADR-0023: fewer passes and fewer disk waits in import and comparison

Status: accepted. Date: 2026-10-29. Complements ADR-0004, ADR-0007, ADR-0018 and ADR-0019.

## Context

The user's complete run (141,517 files, 2 TB on four mechanical drives, library on F) took
3 h 58 min of analysis and 13 h 15 min of import. The detail, with numbers from the logs, is
in [rendimiento-2026-10.md](../rendimiento-2026-10.md). Discounting what ADR-0018 and ADR-0019
already fixed, three costs remain that protect nothing:

1. **One extra re-read of each copy when moving between volumes.** The copy was re-read "with
   cache" to compare its BLAKE3 and, before removing the source, it was re-read again without
   cache and compared byte by byte with the source. The first re-read only reads what is in
   RAM (it does not check the disk); on a file larger than the cache (videos of 1 GB or more,
   442 of the 764 GB copied) it reads the whole disk again.
2. **Turn-based reads in the comparisons.** The uncached verification read a block of the copy
   (disk F) and then one of the original (disk E): each disk waited for the other. The
   analysis's duplicate comparison did the same with 1 MiB blocks, which on a single
   mechanical disk force the head to jump every megabyte.
3. **Disk waits that are not needed for recovery.** With `synchronous=FULL`, each journal
   transaction waits for disk F to confirm the write (about 33 ms measured). Marking as done an
   operation that recovery checks again on disk does not need that wait. In addition, the
   worker for places, thumbnails and faces read the library and wrote to its database during
   import, competing for the same head.

## Decision

### Copy with hash while copying (move between volumes)

- `FsOps::copy_no_replace_unflushed_hashed` copies as before and returns the BLAKE3 of the
  bytes it read from the source and wrote to the copy (`hash::copy_new_file_hashed`). By
  default (the test doubles) it copies and re-reads with `hash_file`, as before.
- When moving between volumes, that hash replaces the cached re-read: if it is not the
  analysis one (the source changed), the copy is rejected just as before and the partial is
  deleted.
- The verification that protects the original **does not change**: the
  `remove_source_after_copy` safeguard flushes the copy and its folder to disk, re-reads it
  without cache, requires the journal's hash and compares it byte by byte with the source
  before deleting it.
- When copying (copy mode) the re-read of the destination is kept.
- Accepted consequence: if the disk wrote a copy badly, it is now detected in the uncached
  verification (the source is kept with the usual notice and the copy stays in the library so
  that "Verificar biblioteca" flags it) instead of in the cached re-read, which anyway only
  saw RAM and would not have detected that case.

### Read-ahead in the comparisons and the copy

- `files_equal`, `check_copy_uncached` and the copy read the second file (or the source, in the
  copy) on its own thread, in 8 MiB blocks, while the main thread reads, compares, hashes or
  writes the other. With the files on different disks, both disks work at the same time; on
  the same disk, 8 MiB blocks reduce head jumps.
- At most three blocks per comparison, which are reused (without allocating memory on each
  round). Only for files larger than one block; small ones are compared as before.
- The comparison is exactly the same: same bytes, same length, error if a read fails (never
  "equal" without having read).

### Journal closings without waiting for the disk

- `Db::relaxed_tx` runs a transaction with `synchronous=NORMAL` and always goes back to `FULL`,
  also if it fails. In WAL the database is never left inconsistent; a power cut can undo that
  transaction, and the next normal transaction takes it to disk along with itself.
- It is used only to mark as `done` an operation that went well and that recovery knows how
  to complete by looking at the disk: the rename within the same volume (`move`), the copy in
  copy mode (`copy`) and the deletion of the source (`remove_source`). If the closing is lost,
  the operation stays `pending` and recovery considers it done when it finds it complete (the
  deletion, only if the copy re-read without cache has the journal's hash).
- These still wait for the disk: the `pending` record before touching anything, the closing of
  the copy when moving between volumes (it records in the same transaction the pending
  deletion, which must be on disk before deleting) and all failure closings.
- It saves one wait per file: a rename goes from two transactions with a wait to one, and a
  copy between volumes from three to two.

### Nothing in the background during a job

- While a job runs (analysis, import, undo, free up space, verify), the worker does not search
  for places, thumbnails or faces, and it cuts a face batch in progress. Compatible video
  copies already stopped (ADR-0021). Everything resumes on its own when it finishes.

### Measurement

- `crates/acervo-core/tests/bench_io.rs`: `#[ignore]` measurements in temporary folders
  (`cargo test --release -p acervo-core --test bench_io -- --ignored --nocapture
  --test-threads 1`): import between volumes with large and small files, renames within the
  same volume and byte-by-byte comparison. The results and the model for mechanical drives are
  in `docs/rendimiento-2026-10.md`.

## Discarded alternatives

- **Verify without cache before the rename and not verify again when deleting the source.** It
  would save the same, but it forces changing the safeguard that protects the originals and
  trusting that nothing touched the copy between the two things. The safeguard stays intact.
- **Not comparing the source byte by byte (the copy's BLAKE3 would suffice).** It is the
  ADR-0007 guarantee and it is kept; on small files the source comes from the cache and on
  large ones it is now read in parallel with the copy.
- **`synchronous=NORMAL` for the whole journal.** A power cut could lose the record of a
  deletion already done. Discarded.
- **Unbuffered writes (`FILE_FLAG_NO_BUFFERING`) in the copy.** They would avoid polluting the
  cache with large videos, but they require aligning the end of the file and a different path
  for the last part; the expected gain is smaller than that of the decisions above.

## Pending (proposals, not implemented)

- **Batched journal** for small files: recording several entries as pending in one transaction
  and closing them together would reduce the 6 to 7 waits per file to a few per batch. It
  changes the shape of the journal and its recovery; it needs its own design and cut tests.
- **Duplicate comparison in the analysis**: it confirms 39,752 copies by reading 846 GB (almost
  an hour on the busiest disk). Clones are not touched on import and "Eliminar clones" compares
  byte by byte again before deleting, so it could be postponed to that moment. It is a change
  to ADR-0004 and the user decides.
- **Per-disk turns in the duplicate comparison** (as in import), so that two comparisons do
  not read from the same mechanical disk at the same time.
