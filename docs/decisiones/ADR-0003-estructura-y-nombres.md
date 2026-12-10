# ADR-0003: library structure and names

Status: accepted. Date: 2026-10-27.

## Context

The user asked for names by date and time `YYYY/MM/DD hh:mm`. Windows does not allow `/` or
`:` in file names. They chose monthly folders and asked to consider that two photos from the
same second may be different (another camera). The a6000 videos are named `00001.MTS`,
`00002.MTS` and collide between cards.

## Decision

- Path: `YYYY/MM/YYYY-MM-DD hh.mm.ss.ext`. Seconds are always included.
- Collision: if the stem `YYYY-MM-DD hh.mm.ss` is already taken in the folder (by the
  existing library or by another file in the same batch), `_2`, `_3`... is added. The
  assignment is deterministic: EXIF subsecond, camera (make, model, serial number) and
  original path.
- Uniqueness is by stem, not by full name: this way `foto.arw` and its `foto.xmp` are never
  ambiguous with another photo `foto.jpg` from the same second. The comparison of stems is
  case-insensitive (NTFS is too).
- Lowercase extension, normalizing `.jpeg/.jpe/.jfif -> .jpg` and `.tif -> .tiff`.
- Companions (Sony `C0001M01.XML`, `.THM`, `.AAE`, previous `.xmp`, `.SRT`, Live Photo video)
  take the stem of their main media file and keep their extension in lowercase.
- Screenshots (name `Screenshot`, `Captura de pantalla`, `Screen Shot`, or
  `UserComment = Screenshot`): `Capturas/YYYY/MM/`.
- No reliable date: `Sin fecha/<original name>` (with a suffix if it collides).
- A video's name never depends on its number (`00001`): only on the recording date.

## Consequences

- Names sort chronologically in Explorer.
- Changing an item's date (date adjustment, ADR-0006) implies renaming it together with its
  companions and its `.xmp`.
