# Acervo: implementation plan

Conventions: "main" is the session that coordinates; "track X" is a subagent that works in
its own worktree and branch without touching files from another track. A task is done when
it meets its criterion, has tests that fail if the code is broken (validated by mutation) and
has been reviewed.

## Phase 0: foundations (main)

| Task | Done when |
|---|---|
| Vision, architecture, ADR-0001 to ADR-0013 | In `docs/`. |
| Windows ML proof of concept with YuNet and SFace | Runs on CPU and GPU (done: see ADR-0010). |
| Cargo workspace and contracts: `acervo-meta/src/lib.rs`, `acervo-core/src/{model,platform,hash}.rs` | `cargo test --workspace` green. |
| Interface contract: `src/api/types.ts`, `src/api/backend.ts` | Types and commands defined. |

## Phase 1: parallel tracks

Each track exclusively owns its files. If a track needs to change a contract, it does not
change it: it notes it in its report and main decides.

### Track A: metadata reader (`crates/acervo-meta/`)

| Task | Done when |
|---|---|
| Signature detection of all `Format`s | Per-format tests with minimal headers. |
| TIFF/EXIF: IFD0, ExifIFD, GPS, SubIFDs, previews, `UserComment`, subseconds, `OffsetTime*` | EXIF built byte by byte in both byte orders. |
| JPEG (APP1, SOF), PNG (`eXIf`, IHDR), WebP (VP8/VP8L/VP8X, `EXIF`), GIF, BMP | Tests with minimal files. |
| ISO-BMFF: HEIF/AVIF (`iinf`/`iloc`, `ispe`), CR3 (`CMT1-4`), MP4/MOV (`mvhd`, `tkhd`, `©xyz`, `keys`/`ilst` creationdate) | Tests with constructed boxes. |
| RAF, ORF/RW2 (special signatures), AVCHD MDPM, AVI `IDIT`, Sony XML | Tests with constructed bytes. |
| Robustness: truncated inputs, out-of-range offsets, IFD loops, huge sizes | Deterministic "fuzz" test with no panics. |

### Track B: analysis and plan (`acervo-core`: `scan`, `dedupe`, `dates`, `naming`, `phash`, `plan`, `pipeline`)

| Task | Done when |
|---|---|
| Scan with exclusions, without following links or junctions | Tests on temporary trees. |
| Dates: ADR-0006 priorities, name patterns, validation | Table of cases. |
| Names and deterministic suffix assignment (ADR-0003) | Collision and ordering tests. |
| Duplicates with byte-by-byte confirmation (ADR-0004) | Includes the existing library and a group with equal hash and different bytes (`FsOps` double). |
| dHash and similar groups with a block index | Distance tests and a test that it does not compare everything against everything. |
| Plan: RAW + JPG pairs, companions, categories, decisions, excluded folders, summary | Tests per ADR-0005 rule. |
| Parallel `pipeline::analyze` with progress and cancellation | Test with a fake `Platform`. |

### Track C: persistence and execution (`acervo-core`: `db`, `library`, `query`, `execute`, `adjust`, `xmp`)

| Task | Done when |
|---|---|
| SQLite schema with migrations, WAL, `synchronous=FULL` | Creation and reopen test. |
| `Library::create/open`, `index()`, recovery on open | Tests with a half-written journal. |
| `execute` copy/move with verification, quarantine, free space, cancellation | End-to-end tests with hand-built plans and `FsOps` with injected failures. |
| `undo_batch` | Leaves the source bit for bit as it was. |
| `adjust` (offset and fixed date) with renaming of companions and `.xmp` | Tests and their undo. |
| Queries and facets | Tests for each filter. |
| XMP: writing, reading, foreign XMP left intact | Round-trip tests. |
| Tags, rating, people and faces in the database | `db` API tests. |

### Track D: Windows (`crates/acervo-win/`) and face math (`acervo-core::faces`)

| Task | Done when |
|---|---|
| `FsOps` with `CopyFileExW`/`MoveFileExW` without replacement, free space, same volume | Tests: fails if it exists, preserves date. |
| `Platform` with WIC (scale, orientation, JPEG) and Shell for video; time zone | Round-trip and orientation tests. |
| `FaceEngine` with Windows ML (GPU with fallback to CPU) | Test with the real models. |
| `faces`: input tensors, YuNet decoding, NMS, alignment, cosine, clustering | Numerical tests. |

### Track E: interface (`src/`, `index.html`, `package.json`, `vite.config.ts`)

| Task | Done when |
|---|---|
| Vetting and installation of frontend dependencies | Report in `docs/seguridad/`. |
| SVG `Icon`, light/dark theme, layout | No emojis, `currentColor`. |
| Welcome, Library (virtual grid, timeline, filters), Viewer | Works against `mock.ts`. |
| Import wizard and plan review (all sections, similar ones side by side) | Works against `mock.ts`. |
| People, History (undo), Settings, date adjustment | Works against `mock.ts`. |
| TS logic tested with `node --test` | Tests green and validated by mutation. |

### Track F: places, supply chain, identity and scripts

| Task | Done when |
|---|---|
| `acervo-core::geo` and data in `resources/geo/` with attribution | Tests with known cities. |
| Crate vetting (Rust) | Report in `docs/seguridad/`. |
| `scripts/fetch-models.py`, `scripts/cargo-cooldown.py` | Hash verified; clean lockfile. |
| SVG icon, installer artwork | In `branding/`. |

## Phase 2: integration (main)

| Task | Done when |
|---|---|
| Merge the track branches | `cargo test --workspace` and `node --test` green. |
| `src-tauri`: commands, jobs, `acervo://` protocol, faces and thumbnails queue | The app opens, imports, filters and undoes. |
| End-to-end tests of the whole core (analysis + plan + execution + undo) | `crates/acervo-core/tests/` green. |
| `scripts/mutation-check.sh` | All mutations detected. |
| Code review | Findings resolved. |
| Per-user NSIS installer | They install and the app starts. |
| Manual verification with real files | `docs/03-verificacion-manual.md` completed. |

## Track P1: pause, analysis cache and activity log (ADR-0017)

| Task | Done when |
|---|---|
| `JobControl`: cancel, pause between files and log destination | Pause, resume and cancel-while-paused tests green, with bounded waits. |
| Persistent analysis cache | Identical plan with and without cache; the second pass reads nothing; a damaged or old cache is discarded. |
| Activity log (one file per job, 200 ms batches, rotation) | Batching, cap and rotation tests green. |
| Interface: `Pausar`/`Reanudar` (Pause/Resume), `En pausa` (Paused), `Registro` (Log) panel | `pnpm test` and `pnpm build` green. |

## Track X1: parallel import (ADR-0018)

| Task | Done when |
|---|---|
| Threads per unit (primary and companions) with turns per disk and journal in short transactions | Identical result with 1 and 4 threads; companion after its primary; isolated failures. |
| Own copy in 8 MiB blocks and a single-pass safeguard (uncached re-read + comparison) | The source is never deleted if the copy on disk differs; `hash.rs` and `fs_ops.rs` tests. |
| Pause and cancellation between units; mid-way cuts | Consistent journal, recovery and undo return everything; bounded waits. |

## Track V1: video playback (ADR-0021)

| Task | Done when |
|---|---|
| Pure decision (container, codecs, size, cache) in `acervo-core::video` | Decision, size, rotation and name tests green. |
| Probing and Media Foundation-compatible copy (`acervo-win::transcode`) | Integration test: MP4, rotated MOV and WMV converted to readable H.264; damaged ones fail fast. |
| `video_*` commands, `/proxy/<id>` route, capped cache and background mode | `src-tauri` tests green. |
| Viewer: playback state, progress, cancellation and fallback to the Windows app | `pnpm test` and `pnpm build` green; manual verification 7. |

## Track V2: video quality enhancement (ADR-0022)

| Task | Done when |
|---|---|
| Pure plan (sizes, scaler, RTX minimum, estimates, names) in `acervo-core::enhance` | Unit tests green. |
| D3D11 chain with RTX/Intel super-resolution, deinterlacing and noise (`acervo-win::enhance`) | Integration test: the requested size comes out with audio and super-resolution acts on the RTX. |
| `enhanced` version with journal, recovery and undo (`acervo-core::derived`, schema v5) | `exec_derived` and the end-to-end test green; original byte for byte equal. |
| Long-running `video_enhance` job and `Mejorar calidad` (Improve quality) dialog in the viewer and selection | `pnpm test` and `pnpm build` green; manual verification 9. |
| ONNX model stage (Real-ESRGAN realesr-general-x4v3) | Pending approval of the model export. |
