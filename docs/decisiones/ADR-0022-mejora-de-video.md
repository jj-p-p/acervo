# ADR-0022: improving video quality

Status: accepted. Date: 2026-10-29. Complements ADR-0007, ADR-0016 and ADR-0021.

## Context

The library has many old videos: MTS, AVI and MPG from camcorders (576i and 1080i interlaced)
and 3GP/MP4 from old phones (from 176x144 to 720x576), with noise. The user wants an option to
improve them. Their machine has an NVIDIA GeForce RTX 5060 (driver 32.0.16.2101).

Constraints: no new dependencies (no crates, no npm packages, no FFmpeg, no model downloads),
local, and the originals are never modified. We already use Media Foundation to read and
encode (ADR-0021) and the `windows` crate exposes Direct3D 11.

## Decision

### 1. The enhancement chain

```
Media Foundation (reader)  ->  NV12 in memory, at the encoded size, already rotated
  -> GPU: stage 1 ... stage N (texture to texture, D3D11)
  -> NV12 in memory  ->  Media Foundation H.264 or HEVC encoder (hardware if available) + AAC
```

- The reader uses Media Foundation's video processor only to convert the decoder's format to
  NV12 and rotate (MP4 rotation); it **neither scales nor deinterlaces**: the fields arrive
  intact, with the original's pixel aspect ratio.
- Each **stage** implements `acervo_win::enhance::EnhanceStage` (`process(&GpuFrame) ->
  GpuFrame`, plus two optional queries about super-resolution). The plan
  (`acervo_core::enhance::plan`, pure and tested logic) says which stages there are
  (`Stage::VideoProcessor` or `Stage::Model`) and `build_chain` assembles them.
- The output is limited-range BT.709 NV12; the codec declares BT.709 primaries, matrix and
  transfer. SD input (576 lines or fewer) is taken as BT.601.
- Audio: the same path as the compatible copy (PCM to AAC 128 kb/s). If the audio cannot be
  converted, the video is left without audio instead of not existing.
- Watchdog: it runs on its own thread with the same watcher as the compatible copy
  (`transcode::watched`): 60 s without advancing is a hang; cancelling waits no more than 5 s.

### 2. D3D11 video processor and RTX super-resolution

`VideoProcessorStage` uses `ID3D11VideoProcessor` on the high-performance GPU
(`EnumAdapterByGpuPreference`):

- **Deinterlacing**: the conversion index with the best deinterlacing the driver offers is
  chosen (motion compensation, adaptive, bob or blend) and the previous frames it asks for are
  passed (`PastFrames`, up to 4; the stage keeps its own copies). The field order comes from
  each sample (`MFSampleExtension_Interlaced` and `BottomFieldFirst`) or, if it does not say,
  from the type (`MF_MT_INTERLACE_MODE`). One frame per input frame (25p from 50i): doubling
  the cadence is left for later.
- **Noise reduction**: `NOISE_REDUCTION` filter if `FilterCaps` offers it. "Suave" (Soft) is
  the driver's default value and "fuerte" (Strong) the midpoint between that and the maximum
  (`enhance::filter_level`).
- **Scaling**: from the encoded rectangle to the output size (the pixel aspect ratio is
  corrected here). The driver's automatic processing is off: only what was requested is
  applied.
- **RTX Video Super Resolution**: `VideoProcessorSetStreamExtension` with the GUID
  `{D43CE1B3-1F4B-48AC-BAEE-C3C25375E6F7}` and the structure `{version 1, method 2, enable 1}`
  (the same one used by Chromium, mpv and VLC). It only acts when enlarging.
- **Intel**: VPE extension `{EDD1D4B9-8659-4CBC-A4D6-9831A2163AC3}` (version 3, preprocessing
  mode, super-resolution scaling). **Not tested on Intel hardware**: if the driver rejects it,
  the common scaling is used and it is reported.

**Measured on this machine** (RTX 5060, driver 32.0.16.2101, test
`rtx_super_resolution_acts_from_the_measured_minimum_input`):

- The driver accepts the extension and super-resolution acts with NV12 output (there is no
  need to go through RGB): the frame comes out different from the common scaling (mean luma
  difference of 7 to 9 levels with a test pattern).
- **It only acts with inputs of at least about 172,800 pixels** (480x360 and 640x352 yes;
  480x352, 640x240, 352x288 and 320x240 come out identical to the common scaling). NVIDIA does
  not document this. Therefore, if the video is smaller (`RTX_VSR_MIN_PIXELS`), the plan adds
  a preliminary stage that enlarges it with the common scaling up to that minimum (with
  deinterlacing and noise) and super-resolution then works on that image
  (`enhance::vsr_input_size`). If even so there is no room to enlarge (176x144 at double), the
  common scaling is used and this is explained.
- With a 320x240 taken to 1440x1080 (integration test), the preliminary stage at 480x360 makes
  super-resolution act (measured difference 2.97).

**Per-video check**: accepting the extension does not guarantee that it acts (for example, with
"RTX video enhancement: super resolution" turned off in the NVIDIA panel). In addition, **the
driver applies it to a single video at a time**: measured with two simultaneous enhancements,
one acts and the other comes out equal to the common scaling. A video playing at the same time
in another app (or in the viewer, if WebView2 uses super-resolution) can take it away from the
enhancement. Therefore, at the third frame and then one in every 300, the same input is
processed with a twin processor without the extension and the outputs are compared
(`mean_abs_diff > 0.05`); the largest measured effect is reported (a black or flat frame gives
0 even if it acts). The report and the log say whether super-resolution acted; if not, the
interface suggests checking the NVIDIA panel.

### 3. Without super-resolution

If the machine does not have it (AMD GPU, NVIDIA older than RTX 20, old driver) or the user
turns it off, the chain is the same with the driver's scaling. Without a D3D11 video processor
the enhancement is not offered. Without an HEVC encoder, H.264 is used. Each fallback is noted
in the plan's notes, which the interface shows before starting.

### 4. Place for an ONNX model (pending)

`Upscaler::Model { name, factor }` and `Stage::Model` already exist in the contract;
`build_chain` returns "todavía no está disponible" (not yet available). The planned approach:

- Model: **Real-ESRGAN realesr-general-x4v3** (BSD-3 license), x4, light enough for video.
- Export to ONNX done by us from the official weights, loading them with
  `torch.load(..., weights_only=True)` in an isolated `uv` environment with `exclude-newer`
  and hash locking; the `.onnx` is versioned with its hash and its license in
  `THIRD-PARTY-NOTICES.md`. **Pending the user's approval** (download of weights and Python
  dependencies only to export, never in the app).
- Execution with Windows ML on the GPU, like face recognition (`ml.rs`): a `ModelStage` that
  receives the texture (after deinterlacing and noise reduction in a first video processor
  stage, without scaling), passes it to an RGB tensor, runs the model by tiles and leaves an
  x4 texture that a last video processor stage takes to the output size and to NV12. Nothing
  else in the chain changes.

### 5. The result is a version of the original

- New version type `enhanced` (ADR-0016), label **"mejorada"** (enhanced):
  `2008/05/2008-05-10 14.00.00 (mejorada).mp4`, `(mejorada 2)`... next to the stem of the
  family's master. If the original had no family, one is created with it as master. It is
  never a master or a clone (`RetentionPolicy::rule(Enhanced) = always`), and a date
  adjustment of the family renames it with its label.
- It inherits from the original date, category, camera, place, rating, favorite, description
  and tags; size and duration are those of the output. Faces are not searched in it
  (`faces_state = 1`): they would be the same as the original's.
- **Journal** (ADR-0007), module `acervo_core::derived`: `enhance` batch, `generate`
  operation `pending` before touching the disk; the file is written as
  `<destination>.acervo-parcial`; it is flushed to the physical disk, its BLAKE3 is computed,
  the item (pending) and the family are recorded, it is renamed without replacing and the
  journal is closed with the item visible. If anything fails, the partial is deleted by the
  safeguard and the operation is left `failed`.
- **Recovery**: a pending `generate` is completed if the destination has the journal's hash
  (the hash is recorded before renaming); otherwise, the partial and the item are deleted.
- **Undoing** the batch removes each generated file only if its content is still the
  journal's and the original is still in its place (`OwnFile::Generated`); the original it came
  from is never touched. The family created for the enhancement is undone. An import cannot be
  undone before the enhancements of its videos.
- **Schema v5**: the `CHECK` constraints of `items.version_kind`, `batches.kind` and `ops.kind`
  are widened with SQLite's documented procedure (`writable_schema`, section 7 of "ALTER
  TABLE"): the SQL of the three tables is rewritten, `schema_version` is raised and
  `integrity_check = ok` is required, within the migration transaction. A database with an
  unexpected schema is not migrated.

### 6. The job

- `video_enhance { ids, options }` is a long job (one at a time, like import): one batch, one
  video at a time, with progress (fraction of the current video over the total source bytes),
  **pause between videos**, cancellation (it stops the video in progress without leaving
  files) and activity log (`job = "enhance"`). It checks free space (the estimate plus
  import's 1 GB margin).
- `video_enhance_preview` probes each video and returns the plan (sizes, deinterlacing, scaler,
  notes and estimated size) and the machine's capabilities (`video_enhance_caps`, probed once
  per session).
- Options: size (double, up to 1080p, up to 4K; it is never reduced except above 4K), H.264
  (default) or HEVC, deinterlace, reduce noise (no, soft, strong) and use super-resolution.
  Bit rate: 0.12 bits per pixel per frame in H.264 and 0.08 in HEVC, between 2 and 40 Mb/s
  (1080p30 in H.264, about 7.5 Mb/s).

### 7. Interface

"Mejorar calidad" (Improve quality) in the viewer panel (videos) and in the library's
selection bar. The dialog shows what the machine offers, the per-video preview and, once
started, the progress, Pause/Cancel (`Pausar`/`Cancelar`) and the log. When finished in the
viewer, the enhanced version opens; the "Versiones de esta toma" (Versions of this shot) list
allows switching to the original and comparing them. History shows the "Mejora de videos"
(Video enhancement) batch with its undo.

## Known limits

- The cadence is not doubled when deinterlacing (50i comes out 25p).
- RTX super-resolution needs the NVIDIA panel setting and does not act below about 480x360
  (hence the preliminary stage); the final quality with very small inputs is limited.
- RTX super-resolution is applied to a single video at a time across the whole machine; the
  integration tests that use it run one at a time.
- The Intel extension is not tested on Intel hardware.
- Subtitles, extra tracks and container metadata are not copied (the date and the rest remain
  in the database and in the `.xmp`).
- An `.xmp` created when editing the enhanced version is not deleted on undo (as in an
  import).
- Frames pass through memory between the GPU and the encoder; with D3D shared between reader,
  processor and encoder it would be faster (future improvement).
- The v5 migration is shared with any other track that changes the schema: when integrating,
  the migrations are numbered in order.

## Tests

- `acervo-core::enhance` (unit): presentation size, output size (boxes, vertical, double, 4K
  cap, never reduce), scaler choice, RTX minimum and preliminary stage, plan with fallbacks
  and notes, bit rate, estimated size, noise levels, effect metric, `(mejorada N)` names and
  the shape of the interface options.
- `acervo-core::db`: v5 migration on a v4 database with data (widens, preserves, still rejects
  foreign values, integrity) and a negative test for an unexpected schema.
- `acervo-core/tests/exec_derived.rs`: version in the family with data and tag inheritance,
  exact undo (byte-by-byte snapshot), names taken by foreign files, videos only, undo order
  relative to the import, keeping what changed or has no original, abandonment and rename
  failure without traces, recovery that discards or completes, and date adjustment with the
  label.
- `acervo-win/tests/enhance.rs` (integration, with a time limit): machine capabilities;
  320x240 to 1440x1080 H.264 with audio, duration and intact original, requiring
  super-resolution to act if the driver accepts it; common scaling without measurement; HEVC;
  cancelling without output and progress that does not go backwards; garbage that fails fast;
  deinterlacing that removes the combing from a synthetic frame; measured RTX minimum; and end
  to end in a temporary library (enhance, version, undo, identical original). Without a GPU or
  without encoders, it says "OMITIDA" (skipped).
- `src-tauri`: total progress, requests without repeats and with a cap, log line.
- `src/lib/enhance.test.ts`: dialog texts (capabilities, plan, totals, result) and version
  label.

Manual verification: `docs/03-verificacion-manual.md`, section 9.
