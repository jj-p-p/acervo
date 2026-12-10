# ADR-0026: step 2 of freeing up space does not re-read the files

Status: accepted. Date: 2026-10-31. Amends ADR-0014; applies the rule of ADR-0019.

## Context

In the real library, preparing 50,443 clones (step 1) took about 3 hours: each clone is
compared byte by byte with its master (or the hash of both is computed in the versions), about
500 GB read from the source drives and as much again from the library. Step 2 repeated that
comparison and also recomputed the clone's hash: double the reading, to confirm something that
had just been checked. The user, rightly, considered it unnecessary.

## Decision

Step 1 does not change: it is the content check that protects the photos.

In step 2, right before deleting each prepared file, the following is required without reading
its content:

- The clone is still in the batch's staging folder (path safeguard, as before), with the
  recorded size and with no modifications after the start of the preparation.
- The clone and the master are still the same files that were recorded right after the move
  (amendment 2026-12-11 below): the same file identity (volume serial and file index) and the
  same NTFS change time. The change time moves with every write or metadata change, and
  user-mode code cannot set it, so an edit that restores the modification date is still seen.
- The master is still in the library, with the expected size (the clone's if it was identical,
  the item's in the other classes) and with no modifications after the start of the
  preparation.

If anything is not met, that file is not deleted and it is reported, as before. The time
reference is the `started_at` of the release batch, which is already in the journal: it also
works for preparations made before this change.

## Consequences

- Deleting tens of thousands of files goes from hours to minutes.
- Residual risk: a change that keeps the size, the modification date and the change time. On
  NTFS that is not possible from user mode, so it requires a driver or raw disk access.
  Moves within a drive (ADR-0019) keep their check by size and date only, see below.
- Journals written before this amendment hold no recorded state: their clones are checked by
  size and modification date only, as before. Preparations made from now on record it.
- A file with a modification date in the future (a wrongly set camera clock) is left undeleted
  and reported: it is preferable to leave too much than to delete too much.

## Amendment (2026-11-01): journal by groups

With the content no longer re-read, deletion continued at ~13 files/s: the library disk
(mechanical) went to 97 % busy with two forced journal commits per file, while the source
drives were idle. Deleting in parallel per disk would not have helped: they all wait for the
same journal.

Now files are deleted in groups of 200: each file in the group is checked, all are noted as
pending in one transaction, they are deleted and the result is committed in another. If the app
is cut in the middle, recovery (ADR-0007) resolves each pending one as always: if the file is
still in the preparation it is left as failed and can be deleted again; if it is not there, it
is left as deleted. Pause and cancellation are honored while the group is being checked, never
with pending notes left half-deleted.

## Amendment (2026-12-11): state recorded and compared (security review M-2)

The first version compared only size and modification date. Those can be restored by a
program that rewrites a staged file, so the state of the clone and of the master is now
recorded right after the move (identity and NTFS change time, in the journal's `stamps`) and
compared before deleting. If the state cannot be recorded, the file goes back to its place and
is not journaled as staged. The move on the same volume (ADR-0019) also keeps its check by
size and date, because the file is not reread there either; the change time is not compared
at that point.
