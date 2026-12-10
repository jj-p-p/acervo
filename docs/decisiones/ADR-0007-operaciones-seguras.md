# ADR-0007: safe file operations, journal and undo

Status: accepted. Date: 2026-10-27.

## Decision

- **Two modes.** *Copiar* (Copy, the default): the originals are not touched. *Mover* (Move):
  the originals go to the library and what does not enter goes to
  `.acervo/cuarentena/<batch>/<original path>`. Acervo **does not delete** user files in
  either mode; the user empties the quarantine whenever they want.
- **Never replace.** Copies that open the destination with `CREATE_NEW` (previously
  `CopyFileExW` + `COPY_FILE_FAIL_IF_EXISTS`; see ADR-0018), renames with `MoveFileExW`
  without `MOVEFILE_REPLACE_EXISTING`. `std::fs::rename` is not used because on Windows it
  replaces the destination.
- **Verified copy.** It is copied to `destination.acervo-parcial`, re-read and the BLAKE3 is
  compared with that of the source; only if it matches is it renamed to the final name.
- **Move between drives** (ADR-0015, which replaces the earlier version of this rule): copy,
  re-read and byte-by-byte comparison against the source and, only if it matches, deletion of
  the source. The master is moved, not lost. Move only exists as a rename within the same
  volume. If the source is on a different drive than the library, in move mode that file is
  copied with verification and the original stays where it was; the report says so. What is
  excluded on another volume is not moved to quarantine either.
- **Deleting** is only allowed on files that Acervo created: its `.acervo-parcial` files and,
  on undo, its copies inside the library whose hash matches the one in the journal. A
  safeguard rejects any path outside the library root or that does not appear in the journal
  as the destination of a copy from the same batch. No recycle bin, no recursive deletion.
- **Journal.** Each operation is written to the `ops` table as `pendiente` (pending) before
  touching the disk and as `hecha` (done) afterwards, in SQLite WAL mode with
  `synchronous=FULL`.
- **Recovery.** On open, each `pendiente` is reconciled by looking at the disk: if the final
  destination exists with the expected hash it is completed; if only the `.acervo-parcial`
  exists it is deleted (it is ours and incomplete); if nothing exists, it is marked
  `fallida` (failed).
- **Undoing** a batch (import or date adjustment) walks the journal backwards: moves return to
  their original path without replacement; copies are deleted only if their hash still
  matches (the original is intact). If something prevents reverting an operation (the
  original destination already exists, the file changed), it is reported and the rest
  continue.
- **Space.** Before executing, the total to write per volume is compared with the free space,
  with a 1 GB margin.
- **Cancelling** is safe at any time: it stops between operations.

## Consequences

- Copy mode requires double the space while the user does not clean up the originals.
- An interrupted import stays consistent: what is done is done; what is pending is reconciled.

## Corrections after the independent review (2026-10-27)

- **Undo keeps the only copy.** A library's own copy is deleted on undo only if its original
  (the journal's `src`) exists and is identical to it byte for byte, verified by reading from
  disk. If the user deleted or changed the original, or if a source moved from another drive
  could not be returned, the copy is kept and reported. The safeguard lives in
  `remove_own_file`, the only deletion path for copies.
- **Durability before deleting a source.** The copy is flushed to the physical disk
  (`FlushFileBuffers` after copying it), the final rename is flushed together with the
  folder, and before deleting the source the copy is re-read without cache
  (`FILE_FLAG_NO_BUFFERING`). If any of this fails, the source is kept. The same when
  returning a source to its drive on undo.
- **Recovery.** A pending `remove_source` whose source no longer exists is only considered
  done if the library copy is on disk with the journal's hash; otherwise it is a serious,
  visible alert and nothing is touched. Operations on a disconnected drive are postponed
  (they stay pending) instead of being decided blindly.
- **One job at a time.** Importing, undoing, preparing or deleting clones and adjusting dates
  take a library lock; a second job fails with a clear message. In addition, undo checks again
  before each operation that no later batch started using those files, and stops if so.
- **Date adjustment.** If a rename cannot be reverted, the database points to the file's real
  name and the operation is left done (undoable): no item is left without a record.
- **Paths.** Win32 paths are built from UTF-16 units without lossy conversion, and the scan
  rejects with a clear error names that are not valid Unicode.
