# ADR-0014: freeing up space on the source drives

Status: accepted. Date: 2026-10-27.

## Context

The user's underlying goal is to stop having ~500 GB of photos on every drive and to
consolidate everything into a single library. Copying frees nothing, so at some point the
originals have to be deleted. The user asked for the utmost care and chose that the app may
delete with confirmation.

## Decision

Deletion exists in a single place: the **Liberar espacio** (Free up space) function, which is
explicit, separate from import and in two steps.

1. **Prepare** (undoable). For each original of a finished batch, it is compared **byte for
   byte at that moment** against its copy in the library. If it matches, it is moved with a
   rename on its own drive (instantaneous, without copying) to
   `<drive>\Acervo - para liberar\<batch>\<class>\<original path>` ("Acervo - to free up").
   If it does not match or has changed, it is skipped and reported. Everything is recorded in
   the journal and can be undone.
2. **Delete permanently**. The user types the number of files to confirm. Right before
   deleting each file, it is checked that neither it nor its master changed since the
   preparation (size and modification date; amended by ADR-0026, previously it was compared
   byte for byte again). Only files inside that batch's staging folder are deleted. No recycle
   bin (500 GB would not fit), one file at a time, no recursive deletion.

Classes, which the user chooses separately:

| Class | Content in the library | Verification |
|---|---|---|
| Imported and exact duplicates | yes, identical | byte by byte against the copy |
| Twin JPGs of a RAW | no (the RAW was kept) | the RAW is still in the library with its hash; side-by-side review |
| Discarded similar ones | no | the kept one is still in the library; side-by-side review |

Twins and similar ones are never freed together with the rest by default: they have to be
requested and are shown side by side with what was kept.

## RAW + JPG twin: strict rule

There can be several different photos named `_DSC0003` (the camera counter resets). The name
is never enough. A JPG is the twin of a RAW only if it meets everything (ADR-0005, updated):
same name stem, same EXIF date to the second (and same subsecond if both have it), same make
and model present in both, same serial number if both have it, compatible `Software`, **and
the same image**: dHash distance <= 12 between the RAW's thumbnail and the JPG's, with the same
aspect ratio. If a JPG matches two different RAWs, it is not paired with either. When in any
doubt, the JPG is imported as an independent photo.

## Consequences

- The rule "Acervo never deletes an original" from ADR-0007 becomes: outside Free up space,
  never. Inside, only after double byte-by-byte verification and explicit confirmation.
- Freeing up space in copy mode replaces the need to move between drives.

## Corrections after the independent review (2026-10-27)

- Companions (`.xmp`, `.aae`, XML, `.thm`, `.srt`, Live Photo video) are never candidates, in
  any class: they stay in place.
- The classes that are not byte-for-byte identical to something in the library (`raw_twins`,
  `raw_discarded`, `exports`, `resized`, `near_discarded`) require side-by-side review;
  `raw_twins` and `raw_discarded` come unchecked by default.
- The scan never walks the `Acervo - clones por eliminar` folders (nor the old
  `Acervo - para liberar`): what was prepared does not re-enter the library.

## Experience adjustments (2026-10-29)

- The screen is called "Liberar espacio en los discos de origen" (Free up space on the source
  drives) and begins by clarifying that the library is not touched. The classes are grouped
  into "Copias exactas (seguro)" (Exact copies (safe)), "Versiones distintas de la misma foto
  (revisa antes)" (Different versions of the same photo (review first)) and, only if the
  import was done by copying, "Originales que ya tienen copia en la biblioteca" (Originals
  that already have a copy in the library), with warning styling.
- `in_library` comes unchecked by default: after importing by copying, deleting those
  originals leaves the library's copy as the only one, and that must be chosen deliberately.
- A preparation can be finished another day: `release_pending` (it only reads the journal)
  reports, per release batch, how many files remain prepared but not deleted and how many were
  deleted. History shows "Preparado: N archivos esperando confirmación" (Prepared: N files
  awaiting confirmation) and opens step 2 with the batch and the quantity; deletion still
  requires typing the exact quantity and verifies each file again. Tests in
  `tests/exec_release.rs`.
- The side-by-side review shows 100 masters per page, "Páginas revisadas: N de M" (Pages
  reviewed: N of M) and supports Re Pág / Av Pág (Page Up / Page Down); the rule of going
  through all the pages is maintained.
