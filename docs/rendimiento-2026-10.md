# Performance: where the hours of the full run went (October 2026)

Analysis of the user's real run using the activity logs
(`%LOCALAPPDATA%\com.kakas.acervo\registros`), a read-only copy of the library database and the
analysis cache. No measurement was made on the user's folders or on `F:\Acervo`. The decisions
are in [ADR-0023](decisiones/ADR-0023-rendimiento.md).

## The run

| Stretch | Start | End | Duration |
|---|---|---|---|
| Analysis (13 folders on E, F, G and H; library on F) | Oct 28 11:33 | Oct 28 15:31 | 3 h 58 min |
| Plan review by the user (not Acervo time) | 15:31 | Oct 29 02:17 | n/a |
| Import in move mode | Oct 29 02:17 | Oct 29 15:33 | 13 h 15 min |

Machine: 32 GB of RAM, 20 threads. Library on a 4 TB WD Red Plus (WD40EFZZ, 5400 rpm); sources
on 2.5" 1 TB 5400 rpm drives (Toshiba MQ04ABF100, Seagate ST1000LM035, WD WD10JPVX). C and D are
NVMe and did not take part in this run.

**Important:** both runs used code from before several improvements already integrated into
`main`. The analysis already read each drive once with its own reader and the cache (ADR-0017),
but compared duplicates one at a time. The import started at 02:17 and parallel import
(ADR-0018) was integrated at 02:49: it ran one file at a time, with `CopyFileExW`, cached
re-read, uncached re-read and byte-by-byte comparison separately, and re-reading each rename
within the same volume (which ADR-0019 fixed).

## Analysis: 3 h 58 min

| Stage | Duration | What limits it |
|---|---|---|
| Scan of 141,517 files | 1 min | file system metadata |
| Cache | 41,376 files not re-read | n/a |
| Reading 71,165 files (1.6 TB) | 2 h 0 min | drive E |
| Byte-by-byte comparison of 39,752 identical copies | 1 h 57 min | disk reads, one comparison at a time |
| Similar photos (10,157 groups) | 9 s | CPU |

Reading per drive (each drive with its own reader, in parallel):

| Drive | Files | Data | Time | Rate |
|---|---|---|---|---|
| E (2.5") | 20,282 | 640 GB (491 GB are MP4 game recordings) | 1 h 59 min | 89 MB/s, 2.8 files/s |
| F (library, 3.5") | 39,713 | 749 GB (501 GB of ARW) | 1 h 14 min | 167 MB/s, 8.9 files/s |
| H (2.5") | 11,170 | 234 GB | 35 min | 110 MB/s, 5.2 files/s |

The analysis read is already at the physical limit: each byte is read once, continuously, and
the slowest drive (E, 640 GB at 89 MB/s) sets the two hours. A second run over the same folders
comes from the cache.

The byte-by-byte comparison re-read 846 GB (each group's representative is re-read for every
copy: 1023 GB counting that; per drive, E 323 GB, H 289 GB, F 274 GB, G 137 GB). It was done
one pair at a time and with 1 MiB blocks alternating between the two files: 120 MB/s in total.
Of those pairs, 25,331 (363 GB) have both copies on different drives and 14,421 (149 GB) on the
same drive.

## Import: 13 h 15 min

60,738 files, 1.6 TB. Time attributed to each log line (the lines have one-second resolution and
the run was one file at a time, so the difference between lines is the time of each step):

| Source -> library | Step | Files | Data | Hours | files/s | MB/s |
|---|---|---|---|---|---|---|
| F -> F | rename + full re-read | 36,114 | 837 GB | 3.28 | 3.06 | 71 |
| E -> F | copy + cached re-read | 5,732 | 441 GB | 2.29 | 0.69 | 54 |
| E -> F | uncached re-read + comparison + delete source | 5,731 | 441 GB | 2.21 | 0.72 | 55 |
| H -> F | copy + cached re-read | 12,803 | 302 GB | 2.38 | 1.50 | 35 |
| H -> F | verification + delete source | 12,803 | 302 GB | 2.26 | 1.58 | 37 |
| G -> F | copy + cached re-read | 6,087 | 21 GB | 0.41 | 4.11 | 14 |
| G -> F | verification + delete source | 6,087 | 21 GB | 0.41 | 4.08 | 14 |

By type and size (copies between volumes, copy step only):

| Type | Size | Files | Data | Hours | s/file | MB/s |
|---|---|---|---|---|---|---|
| video | 1 GB or more | 101 | 442 GB | 2.07 | 73.6 | 60 |
| video | 100 MB to 1 GB | 569 | 123 GB | 0.79 | 5.0 | 44 |
| RAW | 10 to 100 MB | 4,551 | 112 GB | 0.78 | 0.62 | 40 |
| image | 1 to 10 MB | 10,744 | 38 GB | 0.77 | 0.26 | 14 |
| image | less than 1 MB | 6,990 | 2 GB | 0.33 | 0.17 | 2 |

What the numbers show:

- **There were no stalls.** The 78 pauses of more than a minute between lines (3.2 h in total)
  are all large videos from `E:\RESP\CLIPS` (up to 35 GB each): each one took the same in the
  copy as in the verification, about 60 MB/s in each.
- **Large videos are half of the bytes.** 101 files of 1 GB or more are 442 of the 764 GB
  copied between volumes. None fits in the system cache, so the "cached" re-read of the copy
  read the whole of drive F again, and the verification read first a block from F and then one
  from E, without overlapping them: F and E worked in turns.
- **Small photos pay a fixed cost per file.** On G and H, 0.25 s per file in each step, when the
  data alone takes 0.03 to 0.05 s. That cost is disk waits: data and folder syncs
  (`FlushFileBuffers`), renames with direct writes and each journal transaction (SQLite in WAL
  with `synchronous=FULL`: each commit waits for drive F). With the RAW files renamed on F it
  measures cleanly: 0.34 s per 25 MB file at 106 MB/s of reading leaves about 0.10 s fixed for
  three waits, about 33 ms each.
- **The faces worker ran at the same time.** The database shows 60,567 items with faces
  processed and 22,547 faces: the background worker read photos and videos from F and wrote to
  its database while the import copied and verified on that same drive.

## How long it would take today (`main` before this track)

A model, not a measurement: drive F delivers about 110 MB/s in sequential read and write under
real use (what was measured in the run), the 2.5" drives about 90 to 100 MB/s, and each wait for
drive F about 33 ms.

| Part | Real run | `main` (estimated) | This track (estimated) |
|---|---|---|---|
| F -> F, 36,114 renames | 3.3 h | 1.0 h (3 waits per file) | 0.7 h (2 waits) |
| Copies between volumes, writing on F (764 GB) | n/a | 2.4 h | 2.4 h |
| Cached re-read of large videos (442 GB) | n/a | 1.1 h | 0 |
| Verification of large videos (442 GB, F and E) | n/a | 2.4 h (in turns, 52 MB/s) | 1.2 h (at the same time) |
| Verification of the rest (322 GB, original cached) | n/a | 0.8 h | 0.8 h |
| Waits per file in the copies (24,622) | n/a | 1.8 h (8 per file) | 1.6 h (7) |
| **Import** | **13.2 h** | **about 9.5 h** | **about 6.7 h** |
| Analysis: reading | 2.0 h | 2.0 h | 2.0 h |
| Analysis: comparison of copies | 1.96 h | 1.1 to 1.5 h (8 threads, 1 MiB blocks) | close to 1.0 h |

The threads of ADR-0018 overlap the work of different drives, but here almost everything goes
through F (writing, re-reading and the journal), so the model adds up F's times.

## Measurements on this machine (SSD and system cache)

`cargo test --release -p acervo-core --test bench_io -- --ignored --nocapture --test-threads 1`,
in temporary folders on C (NVMe). On a cached SSD the waits of a mechanical disk do not appear;
it is useful for comparing versions of the code. Medians of 3 runs, alternating the base version
and the new one (the machine is quite noisy: up to 30 % between runs).

| Measurement | Base (`main`) | This track |
|---|---|---|
| Journal transaction that waits for the disk / without waiting (`relaxed_tx`) | 1.52 ms | 0.04 ms |
| Rename within the same volume, 2000 x 16 KiB, per file | 3.2 / 3.2 / 3.6 / 4.2 ms | 2.5 / 2.0 / 2.6 / 1.9 ms |
| Uncached verification against the original, 4 x 256 MiB | 0.63 / 1.00 / 0.63 s | 0.56 / 0.76 s |
| Byte-by-byte comparison, 4 x 256 MiB (cached) | 0.30 / 0.38 s | 0.38 / 0.41 s |
| Move between volumes, 6 x 160 MiB | 6.6 / 10.1 / 4.9 / 5.4 s | 5.9 / 5.5 / 6.7 / 5.4 s |
| Move between volumes, 800 x 256 KiB, per file | 23 / 20 / 15 / 10 ms | 19 / 13 / 23 / 13 ms |

Reading: the saving of one wait per file is clear (renames 35 % faster even on NVMe, where a wait
costs 1.5 ms and not 33). What large videos gain (one less pass over the library drive and reads
from two drives at the same time) does not show on an SSD with everything cached: there the disk
is not the limit and the original is never read from disk. Small-photo copies stay within this
machine's noise. What the tests do check (`exec_rendimiento.rs`) is the count: when moving
between volumes, the copy is re-read only once (the uncached verification before removing the
source) instead of twice.

## What remains limited by the physics of the disks

- **Reading everything once in the analysis** (2 h in this run, set by E at 89 MB/s): each
  file's BLAKE3 needs all its bytes. The cache avoids repeating it.
- **Writing each byte to F and re-reading it from disk** before removing an original: 764 GB
  twice is about 3.9 h at 110 MB/s. It is the ADR-0007 guarantee and it is not touched.
- **Re-reading the original to compare it byte by byte**: on another drive, now in parallel with
  the re-read of the copy; on small files it comes from the cache.
- **One disk wait for each step that must survive a power cut** (pending journal, copy data,
  final name, record of the deletion before deleting): about 6 to 7 per copied file. Grouping
  them into batches is the next possible improvement (see ADR-0023).
