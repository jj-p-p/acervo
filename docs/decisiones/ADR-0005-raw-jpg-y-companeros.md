# ADR-0005: RAW + JPG pairs and companion files

Status: accepted. Date: 2026-10-27.

## Decision

**RAW + JPG pair** (hardened on 2026-10-27, see ADR-0014): a JPG (or HEIC/HIF) is the twin of
a RAW only if all of the following hold. There can be several different photos named
`_DSC0003`.

1. Same name stem, case-insensitive, in any folder.
2. Same EXIF capture date to the second, present in both; same subsecond if both have it.
3. Same make and model, present in both.
4. Same body serial number if both have it.
5. The JPG's `Software` is absent or equal to the RAW's (if it differs, it is an edit).
6. Same image: dHash distance <= 12 between both thumbnails and same aspect ratio (2 %, or
   the inverse).

If a JPG matches two different RAWs, it is not paired with either. When in doubt, the JPG is
imported as an independent photo.

The RAW is kept. The twin JPG does not enter the library (copy mode) or goes to quarantine
(move mode), with reason `gemelo_raw` (twin RAW) in the report. If the same RAW has several
twin JPGs (identical copies in several folders), all of them stay out.

**Companions** (they follow the destination of their main media file and take its name stem):

| Companion | Rule |
|---|---|
| `C0001M01.XML` (Sony XAVC S) | same folder, video stem + `M01` |
| `.THM` | same folder and stem |
| `.AAE` (Apple edits) | same folder and stem |
| Previous `.xmp` (Lightroom, darktable) | same folder, `stem.xmp` or `name.ext.xmp`; if there is a RAW and a JPG with the same stem, it goes with the RAW |
| `.SRT` (DJI telemetry) | same folder and stem |
| Live Photo video (`.MOV`/`.MP4`) | same folder and stem as a non-RAW image, date difference <= 3 s or no date |

An orphan companion (without media) is neither imported nor touched.
