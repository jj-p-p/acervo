# Acervo: architecture

Date: 2026-10-27. Non-trivial decisions are in `docs/decisiones/`.

## Overview

```
┌──────────────────────── src/ (React + TS) ────────────────────────┐
│ Welcome · Library (grid, filters) · Viewer · Import (wizard +      │
│ plan review) · People · History · Settings                         │
└──────────── invoke / events ───────────── acervo://  (thumbnails, │
                                             previews, video)      │
┌──────────────────────── src-tauri (shell) ────────────────────────┐
│ commands, background jobs, acervo:// protocol,                     │
│ import session state, single instance                              │
└───────┬──────────────────────────┬────────────────────────────────┘
        │                          │
┌───────▼────────── crates/acervo-core ──────────┐  ┌──── crates/acervo-win ────┐
│ scan · hash · dedupe · dates · naming · plan   │  │ WIC: decode, scale,        │
│ execute (journal, undo, recovery) · db         │◄─┤ orient, JPEG              │
│ query · xmp · phash · faces (math)             │  │ Shell: video thumbnails    │
│ geo · pipeline (orchestrates with `Platform`)  │  │ Windows ML: YuNet + SFace  │
└───────┬────────────────────────────────────────┘  │ fsops: no-replace copy/    │
        │                                           │ move, time zone, free      │
┌───────▼────────── crates/acervo-meta ──────────┐  │ space, volume              │
│ Dependency-free metadata reading: TIFF/        │  └────────────────────────────┘
│ EXIF, JPEG, PNG, WebP, GIF, BMP, HEIF/AVIF/CR3,│
│ RAW TIFF (ARW, CR2, NEF, DNG, ORF, RW2, PEF...),│
│ RAF, MP4/MOV/3GP, AVCHD MTS (MDPM), AVI, Sony  │
│ XML                                            │
└────────────────────────────────────────────────┘
```

Dependency rule: `acervo-meta` depends on nothing. `acervo-core` depends on `acervo-meta`,
`rusqlite` (bundled SQLite), `blake3`, `serde` and `thiserror`, and is portable: everything
that touches Windows goes through the `Platform` trait and the `FsOps` trait, with fake
implementations in the tests. `acervo-win` implements those traits with Microsoft's `windows`
crate. `src-tauri` ties everything together.

## Library on disk

```
<Library>/
  2019/
    03/
      2019-03-12 18.42.07.arw        RAW (its twin JPG does not enter)
      2019-03-12 18.42.07.xmp        metadata sidecar (only if the user added something)
      2019-03-12 18.42.07_2.jpg      another camera, same second
      2019-03-12 18.45.10.mts        a6000 AVCHD video (date from the MDPM)
      2019-03-12 18.50.00.mp4        XAVC S
      2019-03-12 18.50.00.xml        its companion C0001M01.XML, renamed
  Capturas/2021/07/2021-07-01 10.00.00.png
  Sin fecha/foto rara.jpg
  .acervo/                           hidden
    acervo.db                        SQLite (WAL)
    cuarentena/<batch>/<original path> only in move mode
```

`Capturas` means screenshots, `Sin fecha` means no date, `cuarentena` means quarantine, and
`foto rara.jpg` ("odd photo") is just a sample file name.

- Name: `YYYY-MM-DD hh.mm.ss` + suffix `_2`, `_3`... if the base name is already taken +
  lowercase extension (`.jpeg`, `.jpe` and `.jfif` become `.jpg`, `.tif` becomes `.tiff`).
- Uniqueness is guaranteed by **name stem** (without extension) within the folder, so each
  file has its own `.xmp` and companions without ambiguity.
- The order for assigning suffixes within the same second is deterministic: subsecond, camera
  (make, model, serial number), original path.
- The thumbnail and preview cache lives outside the library, in
  `%LOCALAPPDATA%\Acervo\cache\`, addressed by content hash.
- Configuration (known libraries, theme) lives in `%APPDATA%\Acervo\config.json`.

## Import flow

1. **Scan** (`scan`): walks the source folders without following symbolic links or
   junctions. It excludes the library itself, `.acervo`, `$RECYCLE.BIN`, `System Volume
   Information`, `AppData`, `node_modules`, `.git`, `Windows`, `Program Files*`,
   `ProgramData` and hidden or system folders. It classifies by extension: media (image,
   RAW, video), companion (`.xml`, `.thm`, `.aae`, `.xmp`, `.srt`) or other.
2. **Per-file analysis** (in parallel, 4 threads by default): BLAKE3 hash of the whole file,
   metadata (`acervo-meta`), date from the Sony XML if present, 320 px thumbnail and 64-bit
   dHash for images (through `Platform`). Files whose path, size and modification date match
   the persistent analysis cache (`analysis_cache`, ADR-0017) are taken from it without
   reading them; each new result is stored there in batches.
3. **Duplicate confirmation** (`dedupe`): files are grouped by (size, hash), including the
   files already in the library, and each member is **compared byte for byte** with the first
   one in the group. Only confirmed groups are duplicates; if a comparison differs, the group
   is split.
4. **Similar ones** (`phash`): non-identical images with a dHash Hamming distance <= 6 and a
   similar aspect ratio are grouped for review. Without a user decision, all of them are
   imported.
5. **Plan** (`plan`, pure function): resolves dates, RAW + JPG pairs, companions, category
   (normal, screenshot, no date) and destination name. The user reviews it, can exclude
   folders and decide on the similar ones; each change recomputes the plan.
6. **Execution** (`execute`): checks free space and then applies the plan with the journal in
   SQLite (state `pendiente` (pending) before touching the disk, `hecha` (done) when
   finished). Four threads work at once, each with a primary file and its companions, with
   turns per physical disk (one if it is mechanical) for copying and re-reading (ADR-0018).
   - Copy: `source → destination.acervo-parcial` (fails if it exists), re-read and compare
     hash, rename without replacement to the final destination.
   - Move within the same volume: rename without replacement (the content does not change),
     checking before and after that size and modification date are those of the analysis; if
     the analysis does not have the date, the file is re-read and the hash compared
     (ADR-0019). The full re-read remains available on request with `Verificar biblioteca`
     (Verify library, in History).
   - Move with the source on another drive: it is copied with verification and the original is
     **not touched**. Acervo never deletes an original.
   - What does not enter (duplicates, twin JPGs, discarded similar ones) goes, in move mode,
     to `.acervo/cuarentena/<batch>/` reproducing the original path; in copy mode it is not
     touched.
7. **Record**: each imported media file is stored in `items`; what was excluded is stored in
   `excluded` with the reason, for the report.
8. **Afterwards**: reverse geolocation of those with GPS, and, in the background, missing
   thumbnails and faces.

**Undoing** a batch walks the journal backwards: moves go back to their original path
(without replacement) and Acervo's own copies are deleted only if their hash still matches.
**On opening** the library, operations left `pendiente` (power cut, forced close) are
reconciled: Acervo looks at what exists on disk and completes or reverts each one.

**Pause and log (ADR-0017).** Analysis, import and `Eliminar clones` (Delete clones) can be
paused and resumed; the pause is honored between files (in import, between units: what is in
progress finishes with its verification, ADR-0018) and cancelling while paused ends
immediately. Each of those jobs leaves an activity log in one file per job and shows it in
the interface.

## Date resolution (ADR-0006)

In priority order, using the best evidence from **all** identical copies of a file:

1. EXIF `DateTimeOriginal` (or `CreateDate` if missing), camera local time.
2. Video container: Sony XML (`CreationDate` with time zone), AVCHD MDPM (local time),
   `com.apple.quicktime.creationdate` (with time zone) or `mvhd` (UTC, converted to the local
   time of that date using Windows rules).
3. File name with date and time (`IMG_20190312_184207`, `PXL_...`, `Screenshot_...`,
   `WhatsApp Image 2019-03-12 at 18.42.07`, `VID-...`, `20190312_184207`).
4. Name with date only (`IMG-20190312-WA0001`) + the file's modification time, only if the
   modification date falls on the same day.
5. Modification date only: it is **not** used for naming. The file goes to `Sin fecha/` and
   the date is left as a suggestion in the interface.

## Contracts between modules

The shared types live in `crates/acervo-core/src/model.rs` and
`crates/acervo-meta/src/lib.rs`. Summary:

- `acervo_meta::read_meta(path) -> Result<MediaMeta, MetaError>`: detects the format by
  signature (not by extension) and returns capture date (`Timestamp` with local or UTC base
  and optional offset), camera, dimensions, orientation, GPS, duration, exposure and embedded
  JPEG previews (RAW). `read_sony_xml(path) -> Option<Timestamp>`.
- `Platform` (core, implemented in win): `utc_to_local(unix) -> DateTime`,
  `thumbnail(path, kind, previews, out_jpeg, max_px) -> Result<RgbImage>`,
  `decode(path, kind, max_px) -> Result<RgbImage>`.
- `FsOps` (core, implemented in win): `copy_no_replace`, `rename_no_replace`, `remove_file`,
  `create_dir_all`, `same_volume`, `free_space`, `hash_file`, `files_equal`, and with a
  default implementation `flush_file`, `flush_dir`, `hash_file_uncached`,
  `copy_no_replace_unflushed`, `check_copy` (uncached re-read and comparison in a single
  pass, ADR-0018), `file_stamp` (size and date without reading, ADR-0019), `read_all`,
  `device_key`, `is_rotational`.
- `FaceEngine` (core, implemented in win): `detect(&RgbImage) -> Vec<f32 outputs>`,
  `embed(&RgbImage 112x112) -> [f32; 128]`. The math (input, YuNet decoding, NMS, alignment,
  similarity, clustering) is pure and lives in `core::faces`.

## Interface security

- Strict CSP: no network, only `self`, `ipc:` and the `acervo:` protocol.
- The `acervo://` protocol serves by **identifier** (hash or item id), never by path: the
  interface cannot request arbitrary files from the disk.
- Videos that `<video>` cannot play are converted with Media Foundation to an H.264 + AAC copy
  in the app cache (`/proxy/<id>`), without touching the original (ADR-0021).
- `Mejorar calidad` (Improve quality) generates a new version of the video (deinterlacing,
  noise, RTX super-resolution with the D3D11 video processor) that enters the library with a
  journal and is undone from History; the original is not touched (ADR-0022).
- Paths coming from the interface (source folders, library) are canonicalized and validated in
  Rust; destructive operations do not exist as a command.
- No `assetProtocol`, no Tauri `shell` or `fs`; only `dialog` (choosing folders) and `opener`
  (opening a folder in Explorer or a video in the system app).
