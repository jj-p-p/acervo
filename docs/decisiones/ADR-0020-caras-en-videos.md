# ADR-0020: faces in videos, wider detector reach and automatic assignment

Status: accepted. Date: 2026-10-29. Complements ADR-0010 (face recognition).

## Context

Until now faces were searched only in photos: the worker marked videos as processed without
looking at them, so a person never appeared in their videos and the "videos of Ana" filter
returned nothing. In addition, the user reported two problems with photos:

- The detector **does not see faces** in some photos (groups, small or profile faces).
- The app **asks again for the name** of someone already named: faces very similar to
  "Alexandra Velis" kept coming out as "Sin nombre" (Unnamed) groups.

Constraints: no new dependencies (Media Foundation from the `windows` crate is used, already
present), never hang on damaged videos (the library has MP4/MOV files without `moov`) and
never lose a name that the user set.

## Decision

### 1. Video frames with Media Foundation

`Platform::video_frames(path, max_px, tolerance_ms, choose)` (`acervo-win/src/video.rs`) opens
the file with `IMFSourceReader` and its video processor (`MF_SOURCE_READER_ENABLE_VIDEO_
PROCESSING`, RGB32 output), reports the duration (`MF_PD_DURATION`) so that the core chooses
the instants, and for each one it seeks (`SetCurrentPosition`) and decodes forward until it
arrives (at most 45 samples after the key frame). Each frame:

- is cropped to the visible aperture (`MF_MT_MINIMUM_DISPLAY_APERTURE`, e.g. 1080 of 1088),
- is widened according to the pixel aspect ratio (HDV 1440x1080 looks like 1920x1080),
- is reduced to 1280 px on the longer side,
- is rotated according to `MF_MT_VIDEO_ROTATION` (90 = rotate clockwise, like a vertical phone
  video). The direction was checked against the Shell thumbnail of an MP4 written with that
  rotation (test `rotated_video_frames_match_the_shell_thumbnail`).

**Robustness.** Everything runs on its own thread in background mode
(`THREAD_MODE_BACKGROUND_BEGIN`: lower CPU and disk priority) with a total cap of 90 s per
video. If it is exceeded, the thread is asked to stop, the item is left as failed and the
worker continues (Media Foundation cannot be aborted from outside: in the worst case a thread
is left finishing on its own). A file without `moov`, garbage, empty or nonexistent fails when
opened, in milliseconds. If a truncated video delivers some frames and then fails, the ones
obtained are used.

`tolerance_ms`: when sampling, a frame up to 1 s before the requested instant is accepted (no
extra decoding after each key frame). With 0, the first frame at or after the instant is
delivered: this is how it goes back exactly to a face's frame to regenerate its crop.

### 2. Which frames to look at

`video_faces::frame_times(duration)`: 5 % of each edge is skipped (fades, camera pointing at
the floor), the central stretch is divided into `n = ceil(stretch / 4 s)` parts, with `n`
between 1 and **12**, and the center of each part is taken. A 2 s clip gives 1 frame; a 20 s
one, 5; one of 1 min or more, 12. With unknown duration, the first frame is looked at.

Why 12 and 4 s: a person who appears in a home video is usually there for several seconds;
every 4 s is enough to see them from the front at least once. The cap bounds the cost of a
video to that of a dozen photos, whatever its duration (long videos are few).

### 3. One face per person and per video

The same person appears in many frames. `video_faces::dedup` groups the detections of the
whole video by leader, in descending order of quality (quality = YuNet score times the box
side, saturated at 112 px, SFace's input): each face joins the group with the most similar
centroid if the cosine reaches **0.40** (the same general clustering threshold; within a video
the light and the camera stay the same and the same person usually exceeds it by far), **and
if that group does not already have a face from the same frame** (two simultaneous faces are
two people, even if they look alike: twins). Each group is stored as a single face: box and
frame of its best face, and as vector the **centroid** of all of them (more stable against
expressions and profiles than a single frame).

In the database, `faces.frame_ms` (migration 4, NULL for photos) stores the frame's instant.
The face crop is stored in the cache when detected (it comes from the already decoded frame);
if the cache is deleted, `acervo://face/<id>` extracts that same frame again with tolerance 0.

### 4. Queue: photos first, videos after

The face queue delivers all pending photos first and then the videos (`ORDER BY kind =
'video', id`), and a batch carries at most 2 videos (each one costs a dozen photos; this way
clustering and progress are updated often and pause responds quickly). "After" was chosen
rather than interleaved because the user names people from photos, which are the majority and
give more faces per second of compute; when the videos arrive, their faces already find named
people. Pause, `faces_enabled` and library switching are honored between items, as with
photos.

Migration 4 also puts back in the queue the videos that earlier versions marked as processed
without looking at them (those with no faces).

### 5. Wider detector reach (photos and frames)

Before: a single YuNet pass (fixed 640x640 input) over the photo decoded at 1280 px. In a
6000 px photo, that is a scale of ~0.11: a face of less than ~150 real px falls below what
YuNet sees (~15 px in its input).

Now (`faces::detect_faces_tiled`):

- The photo is decoded at **2048 px** (oriented according to EXIF, as before: `decode_still`
  applies the orientation and does not rotate twice what the codec already straightened).
- **Whole pass** (large faces) and a **second pass by tiles** of 1024 px with 160 px overlap
  (2048x1365 gives 3x2 tiles), only if the image exceeds 1280 px. Each tile is seen at scale
  0.625: twice the resolution as before. In a tile, faces cut by an inner edge are discarded
  (another tile or the whole pass sees them whole) and at the end everything is merged with
  NMS (IoU 0.3). Cost: 7 YuNet evaluations instead of 1 per photo; YuNet is light (a few
  milliseconds on GPU, tens on CPU) and the SFace vector per face does not change.
- **Score threshold 0.75** (before 0.8). It recovers profile or low-light faces; the false
  detections that get in are discarded from People ("No es una cara", Not a face).
- Minimum box side: 24 px of the decoded image (unchanged; below that the SFace vector is not
  reliable and pollutes the groups).

The tests measure this with a fake engine that only "sees" faces of at least 12 px of the
tensor: a 30 px face in a 2048 photo is not found in a single pass but is found with tiles,
exactly once and in the right place; a 300 px face that crosses tiles comes out only once.

**Re-analyzing the library.** `faces::DETECTOR_VERSION` (now 2) is stored in
`settings.faces_detector_version`. At the start of each step, if the library was analyzed with
a lower version (no mark = 1), all items return to the queue once.

**Without losing names.** `Db::replace_faces` pairs each previous face with the new one that
corresponds best to it, one to one: in photos by box overlap (IoU >= 0.4); in videos, where
the face can come from another frame, by vector similarity (cosine >= 0.5). The new one
inherits the person, the dismissal and the rejections. A named face that the new search does
not find **is kept as it is**. Unnamed faces without a match are deleted, and so are their
cached crops.

### 6. Not asking again about someone who has a name

Cause of the problem: free faces were grouped among themselves without looking at the named
people; the suggestion (cosine >= 0.45 against the person's centroid) was computed, but
"Sin nombre" still showed the group and asked "¿Quién es?" (Who is this?).

Now:

- **Automatic assignment** (`worker::auto_assignments`, when re-clustering): a free face is
  assigned by itself to a person if the cosine against the centroid of their **confirmed**
  faces is >= **0.55** and it beats the second most similar person by >= **0.10**. Never to a
  person rejected for that face, never over a dismissed or already named face. It is marked
  `faces.auto_assigned = 1` (migration 4): those faces do not count toward the centroid (an
  error does not drag others along) and return to "confirmed" if the user assigns them by
  hand. The `.xmp` files of the affected items are rewritten. 0.55 is strict: SFace recommends
  0.363 for "same person" between two single faces, and against a centroid the same person
  gives higher values than between pairs.
- **Faces with a suggestion no longer form "Sin nombre" groups**: they are resolved from the
  suggested person's card ("¿Es Alexandra?", Is it Alexandra?). Naming or dismissing a group
  only touches its faces without a suggestion.
- After naming a group, `after_people_change` re-clusters: the remaining groups that look like
  that person become a suggestion or automatic assignment at that same moment.
- Rejections are always honored: neither suggestion nor automatic assignment for a person
  rejected on that face (tested).

### 7. Interface

- People: video faces carry a mark (video camera icon, with the moment in the video in the
  title) in groups, suggestions and the person's faces.
- Video detail: the People section lists the faces found with the moment at which they
  appear; no boxes are drawn over the player.
- Library: the person filter already searched the faces table, so it returns the videos where
  the person appears, combinable with the type filter ("videos of Ana": person + Videos).

## Consequences

- Analyzing faces costs more: about 7 YuNet passes per photo and up to 12 frames per video. It
  runs in the background, with pause, and the videos at the end.
- The first time a library is opened with this version, faces are searched again in
  everything; names, dismissals and rejections are kept.
- There may be more false detections because of the lower threshold; they are discarded from
  People.
- A wrong automatic assignment is corrected with "No es esta persona" (Not this person) (it
  is left as a rejection and is not repeated).

## Verification

Automatic (`cargo test --workspace`):

- `acervo-core/src/video_faces.rs`: sampling instants (edges, split, cap, unknown duration)
  and deduplication (one person in several frames, different people, faces from the same
  frame, threshold, null vectors).
- `acervo-core/src/faces.rs`: tiles and detection with tiles.
- `acervo-core/src/db.rs` and `db/faces.rs`: migration 4, queue order, `frame_ms`, replacement
  that keeps names, rejections and dismissals, detector version, groups without the suggested
  faces, stored automatic assignment.
- `acervo-core/tests/exec_query.rs`: person filter that returns the video, combined with the
  type, facet and detail.
- `src-tauri/src/worker.rs`: automatic assignment (threshold, margin, rejections, centroid
  only with confirmed faces) and cap of videos per batch.
- `acervo-win/tests/video.rs`: generates real H.264 MP4 files with Media Foundation's
  `SinkWriter` in a temporary folder and checks the instants and orientation of the frames,
  that a key frame is not repeated, that tolerance 0 returns to the same frame, the rotation
  against the Shell, that a garbage, cut (without `moov`), empty or nonexistent file fails in
  under 10 s, and that a minimal time cap returns `TimedOut` without waiting.

Manual (it cannot be automated without models and real faces):

1. With a test library (never the real one) that has a group photo with small faces, a
   vertical phone video with a person and a damaged MP4: open Acervo and wait for People to
   finish.
2. Check that the group photo has more faces than with the previous version, that the video
   contributes a single face of that person (with the video mark) and that the crop is
   upright, and that the damaged MP4 did not stop the progress.
3. Name the person in a photo: their similar faces in other photos and in the video go to them
   or to their suggestions, and no other "Sin nombre" group with their face appears.
4. Filter the library by that person and by type Videos: the video appears.
