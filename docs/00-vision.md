# Acervo: vision

Date: 2026-10-27.

## Problem

Years of photos and videos live scattered across many folders on the PC: copies of SD cards,
phone backups, WhatsApp downloads, "old photos" folders. The same photo shows up as many as
four times, sometimes under a different name. Photos from the camera (Sony a6000) come as
RAW (`.ARW`) + JPG pairs, and the camera's videos are named `00001.MTS`, `00002.MTS`, so the
name says nothing and collides between cards.

The underlying goal: stop having ~500 GB of repeated photos on every hard drive and
consolidate everything, organized and searchable, in a single library on a single drive.

## What Acervo is

A local, offline desktop application for Windows that:

1. **Organizes** all photos and videos into a single library with monthly folders and names
   based on capture date and time: `YYYY/MM/YYYY-MM-DD hh.mm.ss.ext`.
2. **Removes duplicates rigorously**: two files are the same only if they are identical byte
   for byte (same size, same BLAKE3 hash and a confirmed byte-by-byte comparison). Similar
   ones (forwarded over WhatsApp, resized) are shown side by side and the user decides; they
   are never resolved automatically.
3. **Prioritizes the RAW**: when there is a RAW + JPG pair of the same shot, the RAW is kept
   and the JPG stays out of the library (in quarantine if it was moved).
4. **Adds metadata** without touching the originals: tags, rating, description, people and
   place. They are stored in a SQLite database of the library and in a sidecar `.xmp` file
   for each photo, readable by Lightroom, darktable or digiKam.
5. **Recognizes faces** locally (Windows ML, GPU if available): it groups similar faces, the
   user names each group and can then filter by person.
6. **Frees up space** on the source drives when the user asks, in two steps with a double
   byte-by-byte verification and explicit confirmation (ADR-0014).
7. **Filters and searches**: by date, type (photo, RAW, video), camera, person, tag, place,
   rating and text.

## Principles

- **Nothing is deleted unless requested.** Only Free up space deletes, and with double
  verification. The default mode copies: the originals stay intact. Move mode takes
  everything that does not belong in the library to a quarantine inside it. Every operation
  is recorded in a journal that makes it possible to undo the whole import.
- **Nothing is ever written inside a photo or video file.** New metadata goes to the
  database and to the sidecar `.xmp`. RAW files stay bit for bit as they came out of the
  camera.
- **Nothing is ever overwritten.** Every copy or move fails if the destination exists, and
  every copy is verified by re-reading the destination and comparing the hash before it is
  accepted.
- **Plan before action.** First everything is analyzed and a plan is built for the user to
  review (how many are imported, which are duplicates, which RAW + JPG pairs exist, which
  have no date). The disk is touched only after confirmation.
- **Local first.** Nothing leaves the PC: no telemetry, no cloud services. Reverse
  geolocation uses a table of cities included in the installer.
- **Lightweight.** Tauri + Rust + React with no component libraries. Image decoding
  (including RAW and HEIC) and inference use Windows components (WIC and Windows ML), not
  dependencies.

## Version 1 scope

| Included | Out (for now) |
|---|---|
| Import in copy or move mode, with a reviewable plan | Image editing (cropping, developing) |
| Exact duplicates and review of similar ones | Sync with the cloud or the phone |
| RAW + JPG pairs, companions (Sony XML, THM, AAE, Live Photos) | Writing metadata inside the files |
| Dates from EXIF, video container, Sony XML, file name | macOS and Linux |
| `Sin fecha/` (No date) folder and `Capturas/` (Screenshots) folder | Object or scene recognition |
| Library with grid, viewer, filters and search | |
| Tags, rating, description, favorites | |
| People through local face recognition | |
| Place from GPS with offline reverse geocoding | |
| Date adjustment (clock offset or manual date) that renames | |
| Import history and undo | |
| Per-user NSIS installer | |

## User

A person with tens of thousands of photos and videos on a Windows 11 PC, a Sony a6000 camera
(ARW + JPG, AVCHD `.MTS` and XAVC S `.MP4`), phones and WhatsApp. They value the safety of
their files over speed.
