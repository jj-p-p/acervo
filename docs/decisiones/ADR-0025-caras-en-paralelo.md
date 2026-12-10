# ADR-0025: searching for faces in photos with several threads

Status: accepted. Date: 2026-10-30. Complements ADR-0010, ADR-0020 and ADR-0024.

## Context

With detector version 2 (ADR-0020) the whole library returns to the face queue. In the real
library (60,621 items, 30,719 ARW) the worker advanced at ~1 item/s, about 17 hours, with the
GPU at ~6 %. Measured on copies of photos from that library:

| Step | ARW | JPG | DNG |
|---|---|---|---|
| Decode to 2048 px (CPU, WIC) | ~560 ms | 5-90 ms | 70-85 ms |
| Detect with tiles (GPU, DirectML) | ~60 ms | ~60 ms | ~60 ms |
| Re-cluster 22,600 faces (per batch) | ~100 ms | | |

The worker did everything in sequence: the GPU waited for the decoding of each RAW.

Detecting on the ARW's embedded JPEG preview (1616 px, ~7 ms) was evaluated. On one of the test
photos it did not find the 2 faces that the full decoding does find; in that measurement the
preview's orientation was not corrected, so the cause was not established. It is discarded for
now: detection quality is not changed for speed without measuring it.

## Decision

- The photos of each batch are processed with several threads (`available_parallelism / 4`,
  between 2 and 4). Each thread decodes, detects and stores its item; the face engine already
  serves one evaluation at a time (mutex), so the threads only overlap the CPU decoding.
- Videos remain one at a time, after the photos (ADR-0020).
- The batch goes from 8 to 32 items: re-clustering between batches costs ~0.1 s.
- Pause, library switching and jobs on files are honored between items, as before; a database
  failure stops all threads. The per-item "in process" state (ADR-0024) does not change.

## Consequences

- On the same copies: 2.7 photos/s with one thread, 9.3 with four (x3.4). A similar improvement
  is expected in the real library, to be confirmed in use.
- More CPU use while faces are searched; it can still be paused.
- The first pass after updating can write thousands of `.xmp` files (people assigned
  automatically, ADR-0020): it is a few minutes, one time only, during which the remaining time
  shoots up.
