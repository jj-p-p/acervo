# ADR-0021: video playback in the viewer

Status: accepted. Date: 2026-10-29. Complements ADR-0001, ADR-0009 and ADR-0013.

## Context

The viewer plays videos with WebView2's `<video>`, which requests them through the `acervo://`
protocol (`/video/<id>`, with `Range`). Many of the user's videos did not display: the viewer
showed a black box or the generic notice "no se puede reproducir" (cannot be played). The
library has 1916 MP4, 709 MOV, 61 MTS, 41 AVI, 26 MPG, 1 MPEG and 1 3GP files.

WebView2 (Chromium) plays MP4 and WebM with H.264, VP8/VP9 and AV1, with AAC, MP3, Opus or
FLAC audio. HEVC only with the Windows HEVC extension and hardware decoding. It does not open
MPEG-TS (AVCHD MTS/M2TS), AVI, MPEG-PS (MPG/MPEG), WMV or MKV, nor codecs such as MPEG-2,
MPEG-4 part 2 (DivX/Xvid), Motion JPEG, H.263, AC-3, AMR or PCM inside MOV. In addition, MOV
files were served as `video/quicktime`, which WebView2 rejects even when the content is H.264.

Constraint: no new dependencies (no FFmpeg executable alongside). Windows ships Media
Foundation, which reads and decodes most of those formats and encodes H.264 and AAC, and we
already use it through the `windows` crate.

## Decision

### 1. MIME type

MOV, 3GP and 3G2 are the same ISO BMFF family as MP4: they are served as `video/mp4`
(`protocol::video_mime`). With that, H.264 MOV files from cameras and phones play as they are.

### 2. Probing and decision

`acervo-win::transcode::probe` opens the file with `IMFSourceReader` (on its own thread, with a
20 s deadline) and reads the subtype of the first video and audio tracks, the encoded size, the
rotation (`MF_MT_VIDEO_ROTATION`) and the duration (`MF_PD_DURATION`).
`acervo-core::video::decide` (pure, tested logic) decides:

| Case | Decision |
|---|---|
| WebM | original |
| MP4/M4V/MOV/3GP with H.264, HEVC, VP9 or AV1 video and AAC, MP3, Opus, FLAC or no audio | original |
| MP4/MOV with another codec (MPEG-4 part 2, Motion JPEG, H.263, MPEG-2...) or PCM, AMR, AC-3, ALAC... audio | compatible copy |
| MTS, M2TS, AVI, MPG, MPEG, WMV, MKV and any other container | compatible copy |
| Media Foundation does not open it and it is an MP4/MOV without a `moov` box (cut copy or recording) | cannot be played: "el archivo está incompleto" (the file is incomplete) |
| Media Foundation does not open it and it is MP4/MOV/WebM | original (let `<video>` try) |
| Media Foundation does not open it, another container | cannot be played, with Windows' error |

HEVC is tried directly because on machines with the extension and hardware it plays at no
cost; if `<video>` fails, the viewer asks for the copy (see 4). If Media Foundation does not
have the HEVC decoder either, the copy fails and "Abrir con la app de Windows" (Open with the
Windows app) is left.

The decision is stored by **content hash** in memory and in
`%LOCALAPPDATA%\Acervo\cache\videos\<hash>.decision` (one line with a version). "Cannot be
played" is stored only in memory: it can depend on the installed codecs and is re-evaluated
when the app restarts.

### 3. Compatible copy

`acervo-win::transcode::transcode(src, dst, options, cancel, progress)`:

- It reads with `IMFSourceReader` with `MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING`:
  Windows' video processor decodes, deinterlaces (AVCHD 1080i), corrects the pixel aspect
  ratio (AVCHD 1440x1080 with 4:3 pixels comes out 1920x1080), scales and delivers NV12. Audio
  is requested as 16-bit PCM at 44.1 or 48 kHz, mono or stereo (what Windows' AAC encoder
  accepts).
- It writes with `IMFSinkWriter` to MP4 (`MF_TRANSCODE_CONTAINERTYPE`): H.264 at about 0.08
  bits per pixel per frame (between 0.5 and 6 Mb/s; 1080p30 ends up at about 5 Mb/s) and AAC at
  128 kb/s (96 kb/s in mono). It is a preview: size takes priority over fidelity.
- **Size**: the presentation size reduced to fit in 1920x1080 (1080x1920 if vertical), without
  enlarging, with even sides (`video::proxy_size`).
- **Rotation**: the video processor rotates the frame according to `MF_MT_VIDEO_ROTATION`, so
  it is asked for the already rotated size and rotation 0. The copy comes out upright and
  without pending rotation. It was verified that it rotates even if the output declares the
  same rotation as the input, so it is not additionally rotated on the CPU. The test
  `rotated_phone_videos_come_out_upright` fixes the direction with real files at 90, 180 and
  270 degrees (`tkhd` matrix like a phone's).
- **Hardware**: `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS` is requested (the GPU encoder if
  there is one). If it fails when preparing or with the first frame, it is retried in
  software, and lastly without audio (if the audio cannot be converted, the copy ends up mute
  instead of not existing).
- **Robustness**: everything runs on its own thread with `catch_unwind`. If it does not advance
  in 60 s, it is considered hung, cancelled and the thread is abandoned (Media Foundation can
  remain blocked in `ReadSample` with a damaged file; the app never waits for it). Empty,
  garbage or truncated files fail in under a second with a clear message; none hangs or closes
  the app.
- `MF_MPEG4SINK_MOOV_BEFORE_MDAT` (index at the beginning) was tried and left copies with no
  readable frames: it is not used. `<video>` requests the end of the file through `Range` and
  works the same.

Originals are never opened for writing.

### 4. Viewer

`video_playback { id }` returns the mode (`direct`, `proxy`, `unsupported`), the reason and the
copy state (`none`, `running`, `ready`, `failed`, with progress). The viewer (`VideoStage`,
pure state in `src/lib/videoPlayback.ts`):

- `direct`: plays `/video/<id>`. If `<video>` fires `error`, it asks for the copy
  (`video_prepare`) instead of leaving a black box.
- `proxy`: if the copy is ready, it plays `/proxy/<id>`; if not, it requests it and shows the
  thumbnail with "Preparando una copia compatible... N %" (Preparing a compatible copy... N %)
  (it queries `video_status` every 500 ms). Closing the viewer or moving to another video
  cancels it (`video_cancel`).
- `unsupported`, copy failure or error playing the copy: the reason and the button "Abrir con
  la app de Windows" (`item_open_external`), which is also always in the panel.

`/proxy/<id>` is served through the same protocol route, with `Range` and `video/mp4`; the CSP
does not change (`media-src http://acervo.localhost`).

### 5. Cache

- `%LOCALAPPDATA%\Acervo\cache\videos\<hash>-v1.mp4`, next to thumbnails and previews. The key
  is the content and the format version (`PROXY_VERSION`): changing the parameters
  invalidates the old copies without touching anything else.
- Atomic writing: the copy is written to `<name>.<pid>-<n>.tmp` and renamed when finished. A
  temporary file older than one hour (close halfway) is deleted when pruning.
- Cap of 10 GB, pruned after each copy, oldest first (`prune_selection`, like the previews),
  without touching the one just made. Playing a copy updates its date, so the ones in use are
  kept.
- At most two conversions at a time; the one the user requests displaces a background one.

### 6. Background (optional)

Setting "Copias de video compatibles en segundo plano" (Compatible video copies in the
background) (`videoProxiesBackground`, disabled by default; earlier configuration files read it
as disabled). When enabled, the worker (`worker.rs`) walks the library's videos and starts the
copy of the next one that needs it, one at a time, only if there is no long job in progress
(analysis, import, undo, free up), no other conversion, and the cache is below 80 % of the cap
(it never evicts copies to make others that nobody requested). The conversion runs with
`THREAD_MODE_BACKGROUND_BEGIN` (low CPU and disk priority). If a long job starts or the setting
is disabled, it is cancelled.

## Known limits

- It depends on Windows codecs. On N editions without the media feature pack, or without the
  video extensions (HEVC, MPEG-2), some formats cannot be converted: "Abrir con la app de
  Windows" remains.
- The copy takes the first video and audio track. Subtitles, extra tracks and metadata are not
  copied (it is for viewing only).
- A video that changes size halfway is rejected with a message.
- Rotation depends on Windows' video processor applying it (verified on Windows 11 by the
  integration test). If on another version it did not, the copy would come out distorted; the
  test would detect it.
- The conversion is not instantaneous: a 5-minute MTS takes on the order of a minute (more
  without a hardware encoder). That is why it is stored and why the background mode exists.

## Tests

- `acervo-core::video`: decision by container and codecs, messages, unreadable or incomplete
  video, copy size (cap, vertical, anamorphic, even), bit rate, rotation, cache names and
  reading/writing of decisions.
- `acervo-win::transcode` (unit): Media Foundation subtypes to codecs, placement and
  compacting of padded NV12 planes.
- `acervo-win/tests/transcode.rs` (integration, with a time limit): it generates with Media
  Foundation an H.264 + AAC MP4, a MOV with rotation (90, 180, 270) and a WMV; probes them,
  converts them and checks that the copy is readable H.264 (+ AAC), with the expected
  duration, size and orientation (luma of the halves of the first frame) and that the original
  did not change. Garbage, an empty file and a cut MP4 fail in under 30 s without leaving
  output; cancelling leaves no output; progress grows. If the machine cannot generate a
  format, the test says so ("OMITIDA", skipped) and does not fail.
- `src-tauri`: `/proxy/<id>` routes, MIME of MOV and 3GP, pruning by extension, abandoned
  temporary files, cached decisions, MP4 without `moov`, failed and cancelled job, new setting
  in old configurations.
- `src/lib/videoPlayback.test.ts`: viewer transitions (original, copy, original error, copy
  error, unknown progress, late notices) and progress text.

Manual verification (requires the app and real videos; see `docs/03-verificacion-manual.md`):
open an H.264 MOV, a vertical iPhone HEVC MOV, an a6000 MTS, an AVI and an MPG; check that the
MOV plays directly, that the others show progress and then play upright, that closing the
viewer halfway cancels (no `.tmp` is left in the cache) and that the second time they play
instantly.
