# ADR-0008: metadata in SQLite and a sidecar XMP file

Status: accepted. Date: 2026-10-27.

## Context

The user wants to add metadata (tags, people, etc.) to sort and filter, and prefers not to
touch the RAW files: "give them a companion".

## Decision

- **Source of truth**: `<Library>/.acervo/acervo.db` (SQLite, WAL). It travels with the
  library if it is moved to another drive.
- **XMP sidecar**: when the user changes an item's metadata, `<stem>.xmp` is written next to
  the file, with `xmp:Rating`, `dc:description`, `dc:subject` (tags),
  `Iptc4xmpExt:PersonInImage` (people), `exif:DateTimeOriginal` (if the date was adjusted)
  and, if there is a place, `photoshop:City` and `photoshop:Country`. Lightroom, darktable and
  digiKam read it. It is written atomically (temporary file and replacement of Acervo's own
  XMP).
- **Foreign XMP**: if the existing `.xmp` was not written by Acervo (it does not carry
  `acervo:Owner="Acervo"`), it is **not touched**; Acervo writes to `<stem>.acervo.xmp`. This
  way Lightroom's develop settings are not lost.
- **Nothing is ever written inside** a photo or video file, in any format.
- If the database is lost, the `.xmp` files make it possible to rebuild tags, rating,
  description and people (rebuild function in Settings).
