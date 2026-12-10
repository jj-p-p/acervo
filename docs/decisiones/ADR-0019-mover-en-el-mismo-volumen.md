# ADR-0019: moving within the same volume without re-reading, and Verificar biblioteca

Status: accepted. Date: 2026-10-29. Complements ADR-0007, ADR-0017 and ADR-0018.

## Context

In move mode, when the source and the library are on the same volume, import renames the file
(`MoveFileExW` without replacement: on NTFS it is instantaneous and does not touch the data)
and then re-read it in full (`hash_file`) to compare its BLAKE3 with the analysis one, taking
the library disk's turn. On the user's mechanical disk this yielded 2 to 3 files per second
with 25 to 50 MB RAW files: importing from `F:\Fotoss` to `F:\Acervo` took about five hours,
all of it reading.

That re-read does not protect the operation: the rename neither copies nor rewrites bytes, and
the original is never deleted (it remains the same file, with another name). The only thing it
detects is that the file changed between analysis and import (the user edited it, another
program rewrote it). In that case the rule is not to import it: the plan describes content
that is no longer what is there.

## Decision

### Move within the same volume

- The analysis already records, for each file, its size and modification date (Unix seconds,
  `SourceFile.mtime`, the same one used by the ADR-0017 analysis cache).
- Before renaming, the source's size and date are read (`FsOps::file_stamp`, metadata only and
  without following links). If they do not match those of the analysis, the file is **not
  moved** and the usual problem is reported: "el archivo cambió desde el análisis; se dejó en
  su lugar" (the file changed since the analysis; it was left in place).
- If they match, it is renamed without replacement and the size and date of the already moved
  file are read again. The rename preserves the date, so if they differ the file changed in
  the instant between the check and the rename: it is returned to its place, as before when
  the hash did not match.
- If the analysis does not have the file's date (it could not be read), what was done before
  is done: rename and full re-read with the library disk's turn.
- The rename with size and date check **does not take a disk turn**: it only touches metadata
  and does not compete with the long reads and writes of ADR-0018.
- The journal does not change: `move` operation `pending` before touching the disk and `done`
  afterwards, in the same transaction as the item; undo renames back; recovery after a cut
  still checks the moved file's hash (it is a rare case and there is no hurry there).
- Copying and moving between volumes do not change: the copy writes new bytes and is always
  verified by re-reading it, and the original is only deleted after comparing it byte by byte
  with the copy re-read from the physical disk (ADR-0018).

### What is lost and why it is acceptable

Size and date detect any normal edit: when saving, programs change the modification date and
almost always the size. They do not detect:

- an edit that keeps the size **and** leaves the date in the same second (for example, a
  program that rewrites the file and deliberately restores the original date without changing
  its length);
- on FAT32 or exFAT, whose date has a 2-second resolution, an edit of the same size within
  those 2 seconds.

In both cases the file that enters the library is the one the user has: no data is lost or
damaged, because the rename does not touch the bytes. The only thing that can become outdated
is what the analysis read from that file (hash, metadata, thumbnail). Verificar biblioteca
(Verify library) exists to detect that.

### Verificar biblioteca

- An on-demand job, from History: it re-reads from disk each file of the library (items and
  companions, excluding those pending from a half-finished import) and compares its BLAKE3
  with the one in the database. It reports those that are missing, those that do not match and
  those that could not be read.
- **It only reads**: it does not modify, move, repair or delete anything, neither on disk nor
  in the database. The user decides what to do with each problem.
- It reads one file at a time, in path order (sequential reading, best for a mechanical disk)
  and without the system cache (`hash_file_uncached`), so the result reflects what is on the
  disk and not what remained in memory.
- It has progress, pause and cancellation between files, and an activity log, like the other
  long jobs (ADR-0017). While it runs, no job that modifies library files can start, so the
  result is not mixed with an import in progress.

## Consequences

- Importing by moving within the same drive goes from hours of reading to the time it takes to
  write the journal: a few metadata operations per file.
- The main guarantee does not change: no original is deleted on the same volume, no
  destination is replaced, and every move is in the journal and can be undone.
- The full content check stops being done in every import and becomes available on demand, for
  the whole library and not just for what was just imported.
