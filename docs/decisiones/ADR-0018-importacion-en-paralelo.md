# ADR-0018: parallel import

Status: accepted. Date: 2026-10-29. Complements ADR-0007, ADR-0015 and ADR-0017.

## Context

Import executed the plan one file at a time. Measured on the user's PC, moving Sony RAW files
(~25 MB) from a mechanical drive (E:) to the library on another mechanical drive (F:) advanced
at 1 file per second (25 MB/s): 18 hours for 60,000 files. Per file, moving between volumes
did the following, one after another:

1. journal transaction (pending operation; SQLite WAL with `synchronous=FULL`, the database
   lives on F:);
2. `CopyFileExW` + `FlushFileBuffers`;
3. re-read of the copy (`hash_file`) and rename from `.acervo-parcial`, `flush_dir`;
4. closing transaction, and another one to note the pending `remove_source`;
5. safeguard: `flush_file`, `flush_dir`, `hash_file_uncached` of the copy in 1 MiB blocks,
   `files_equal(source, copy)` (another full read of the copy and of the source), deletion of
   the source and another transaction.

Nothing overlapped: while F: re-read, E: sat idle, and each `fsync` of the database waited for
the disk. In addition, the uncached re-read in 1 MiB blocks loses almost a disk revolution
between blocks, and the copy was read twice from F: (uncached re-read and `files_equal`).

The user's condition does not change: "be extremely careful with deleting my photos".

## Decision

### What does NOT change (safety model)

No guarantee of ADR-0007 and ADR-0015 is weakened. For each file, as before:

- The operation is left `pending` in the journal before touching the disk and `done` or
  `failed` afterwards, together with its item or companion in the same transaction.
- The copy goes to `<destination>.acervo-parcial` without replacing anything, is flushed to
  the physical disk (`FlushFileBuffers`), is re-read and compared with the analysis hash
  before the rename.
- The source is only deleted by `remove_source_after_copy`, with its `remove_source` pending in
  the journal, after flushing the copy and its folder to disk, re-reading the copy **without
  cache**, checking that its hash is the one in the journal and that it is **identical byte
  for byte** to the source.
- A companion is only imported if its primary file was imported; families and versions are
  assigned before starting, as before.
- `recover` and `undo_batch` do not change: each entry's `seq` is the same as in a
  single-threaded run.

### Units and threads

`execute` uses `EXEC_WORKERS = 4` threads (`execute_with_workers` allows another number; with 1
it goes one file at a time). The work is split into **units**: a primary file followed by its
companions, which the same thread processes after the primary and only if the primary was
imported. A companion whose primary has no action forms a unit by itself and fails with the
usual message. Threads take units in plan order.

The journal's `seq` is computed before starting with the usual order (primaries and then
companions), so the journal, undo (which walks by descending `seq`: companions before
primaries, and within a `seq`, `remove_source` before `copy` because it is inserted later) and
recovery see the same thing as before. Only the order of the row identifiers and of the log
lines changes.

### Turns per physical disk

Copying and re-reading are the heavy operations. Each physical disk (`FsOps::device_key`, or
the drive if unknown) has turns: **one** if it is mechanical or unknown (`is_rotational`), four
if it is an SSD, the same as the analysis readers. A thread takes:

- the **source** disk's turn while it reads and writes the copy (without flushing it);
- the **library** disk's turn while it goes through the safeguard (flush, uncached re-read,
  comparison and deletion of the source), and while it renames and re-reads in move mode
  within the same volume.

The safeguard's comparison also re-reads the source, but without taking its turn: that source
was just read in order to copy it and almost always comes from the system cache; taking the
source's turn there would stop the next copy and break the pipeline. A turn is never awaited
while holding another one or while holding the database, so there are no cycles. If source and
library are on the same mechanical disk, they share the turn and never overlap.

With mechanical E: and F: this leaves a two-stage pipeline: while one thread reads file `n+1`
from E:, another re-reads file `n` on F:, and the rest write to the journal or wait.

### Journal

Journal writes are short transactions from each thread; the connection (a `Mutex`) is never
held during a disk operation. The closing of the copy and the noting of the pending
`remove_source` now go in **one** transaction (before they were two): both happen after the
verified copy and before touching the source, and if the transaction does not make it,
recovery sees the copy as pending as always. This way each moved file costs three database
`fsync`s instead of four. `synchronous=FULL` does not change.

### Less repeated work, same verification

- **Own copy** (`hash::copy_new_file`) instead of `CopyFileExW`: it opens the destination with
  `CREATE_NEW` (fails atomically if it exists, the same as `COPY_FILE_FAIL_IF_EXISTS`),
  reserves the final size (a contiguous file on a mechanical disk), copies in 8 MiB blocks
  through the system cache and preserves the modification date. Since the data stays in the
  cache, the re-read before the rename (`hash_file`) does not read the disk again. It does not
  inherit the read-only attribute, which in a `CopyFileExW` copy prevented opening it to flush
  it to disk (cameras set it on protected photos). It never deletes anything: a half-written
  partial is cleaned up by `verified_copy` through the safeguard, unless the partial already
  existed.
- **`copy_no_replace_unflushed`** (new in `FsOps`, by default equal to `copy_no_replace`):
  import copies holding the source's turn and calls `flush_file` after releasing it, so the
  source disk does not wait for the destination disk to finish writing. The flush remains
  mandatory before verifying.
- **A single pass in the safeguard** (`FsOps::check_copy`, `hash::check_copy_uncached`): the
  copy is re-read without cache in aligned 8 MiB blocks and each block is compared at the same
  time with the same stretch of the source, read again. It gives the hash of the copy as read
  from the physical disk and the byte-by-byte equality with the source, the same as
  `hash_file_uncached` + `files_equal`, without reading the copy twice. The hash is computed in
  full even if there are differences, to preserve the two messages ("the copy does not match
  the journal" and "the source is not identical"). The trait's default implementation remains
  the combination of the two functions, so the existing test doubles do not change.

Computing the source's hash while copying instead of re-reading the copy was discarded: the
re-read of the copy before accepting it is a documented guarantee (ADR-0007) and, with the
copy in the cache, it costs only CPU.

### Pause, cancellation, errors and progress

- **Pause and cancellation between units.** Each thread calls `wait_if_paused` before taking a
  unit. What is in progress (at most one unit per thread) finishes with its verification and
  its record in the journal; no new unit starts. This replaces the "Import" row of the
  ADR-0017 table: before, one file finished; now up to four units do.
- **Serious error** (the database does not respond) or **panic** in a thread: the others do not
  take another unit, finish theirs and `execute` returns the error (or the panic continues
  toward the caller). The batch is left "in progress" and recovery closes it on reopening, as
  before.
- **Progress**: it is always reported by the calling thread, in order: one at the start, one
  per finished file (with its path) and one at the end. `done` and `bytes_done` count finished
  files and never go backwards.
- **Report**: built at the end in journal order, identical to that of a single thread.
- **Activity log**: the same lines with the same meaning, in the order in which they finish;
  one line is added with the threads and the disks ("mecánico o desconocido, 1 a la vez"
  (mechanical or unknown, 1 at a time) or "SSD, 4 a la vez" (SSD, 4 at a time)).

## Expected speed

It could not be measured on the user's PC (a real import was in progress); the estimate is for
mechanical E: and F: at ~120-150 MB/s and 25 MB files.

- Before, per file and in series: read E: + write F: + flush, uncached re-read in 1 MiB blocks
  (~25 blocks with almost one lost revolution each), `files_equal` (another read of the copy,
  from F: if it was no longer cached, plus that of the source) and 4 database `fsync`s plus 4
  file or folder flushes, everything waiting for the previous one: ~1 s.
- Now the limit is F:, which per file must write 25 MB and re-read 25 MB without cache (both
  are mandatory), plus 3 database `fsync`s. Reading E:, the other threads' transactions and
  the flushes overlap with that. With 8 MiB blocks the disk reads and writes continuously:
  ~0.35-0.45 s per file.

That is, **about 2 to 3 times faster** between two mechanical drives (from ~18 h to ~6-9 h for
60,000 RAW files). The ceiling is set by the destination's uncached re-read, which is not
negotiable. Copying without moving, or with the source or library on an SSD, gains more (four
turns and no uncached re-read when copying). It is worth measuring on the next real import:
the activity log carries the time of each file.

## Consequences

- In-flight memory grows to at most about 100 MB (8 MiB buffers per thread).
- No new dependencies.
- `FsOps` gains two methods with a default implementation (`copy_no_replace_unflushed`,
  `check_copy`); `WinFs` and `StdFs` use the single-pass versions. `WinFs` no longer uses
  `CopyFileExW`.
- Tests (`tests/exec_parallel.rs`, with bounded waits and a `ParFs` double that fails, damages
  or cuts by file name and not by order): identical result with 1 and 4 threads in copy, move
  and move between volumes, with failures (report, items, families, companions, journal with
  `seq` and states, library and sources); companion after its primary; a failure does not
  affect the others; the source is never deleted if the copy re-read from disk differs;
  cancelling halfway leaves the journal consistent and undo returns everything bit for bit; a
  cut halfway is recovered and undo returns all the sources; progress does not go backwards
  and comes from the calling thread; a mechanical disk does one heavy operation at a time and
  an SSD several. `tests/exec_pause.rs` was adapted to the pause between units. The own copy
  and the single-pass verification have tests in `hash.rs` and in
  `acervo-win/tests/fs_ops.rs`. The cut-in-each-operation tests (`e2e_recover.rs`) and the
  end-to-end ones now run with four threads.
