# ADR-0015: masters and clones

Status: accepted. Date: 2026-10-27. Partially replaces ADR-0007 and ADR-0014.

## Context

The user clarified the goal: the original of each photo is not deleted, it is **moved** to the
library; what has to be found and deleted are its **clones**: identical copies, the twin JPG
of a RAW, exports (for example from Lightroom) and rescaled or recompressed versions
(WhatsApp, social networks).

## Decision

### A photo's family

Each photo forms a family: one **master**, which enters the library, and zero or more
**clones**. Clone classes, from most to least safe:

| Class | Rule | Default proposal |
|---|---|---|
| `duplicate` | byte-for-byte identical (ADR-0004) | clone, checked |
| `raw_twin` | JPG/HEIC twin of the RAW (6 conditions of ADR-0005) | clone, checked |
| `export` | same EXIF capture date (and subsecond if both have it), same camera, dHash <= 12 and it is also **derived** | clone, checked |
| `resized` | no capture date in common (WhatsApp strips EXIF), dHash <= 6, aspect ratio within 2 % and with **fewer pixels** than the master | clone, checked |

**Derived** means that it is not a camera original at the same level as the master: it has
fewer pixels, or its `Software` differs from the master's camera, or it lacks the camera that
the master does declare, or its format is different. **Two camera originals of the same
resolution are never clones of each other** unless they are byte-for-byte identical: this way
bursts (nearly identical photos from the same second) are never proposed as clones. Similar
ones that meet no rule remain in manual review as before (ADR-0004).

**Choosing the master** within the family: the RAW; if there is none, the image with camera
data and more pixels; on a tie, the larger file; on a tie, the shorter path.

### Import

- The default mode becomes **move**: the master is moved to the library. On the same drive it
  is a rename. Between drives it is a copy, re-read and byte-by-byte comparison against the
  source and, only if it matches, deletion of the source file. That is moving, not losing: the
  content is verified in the library before it is removed from its previous place. Each step
  is recorded in the journal and can be undone (on undo it returns to its drive with the same
  verification).
- Copy mode remains available for whoever wants to try without touching anything.
- Clones **do not enter** the library and are **not touched** during the import.

### Review and deletion of clones

1. After analysis, the review screen shows each family side by side: master and clones with
   their class, resolution, size, date and path. The user can uncheck any clone (then it is
   imported as its own photo) or change the master.
2. After importing, **Eliminar clones** (Delete clones; the former "Liberar espacio") works in
   two steps: prepare (rename on its own drive to `Acervo - clones por eliminar\<batch>\<class>`,
   undoable) and delete permanently with written confirmation of the quantity. Before
   deleting each clone it is checked again that its master is still in the library with its
   hash, and for `duplicate` also the byte-by-byte equality.
3. Originals that stayed in place because the import was done in copy mode can be freed with
   the same function (class `in_library`, byte-by-byte comparison).

## Consequences

- The contract changes: `ExclusionReason` gains `Export` and `Resized`; `PlanDecisions` gains
  the clones the user unchecked and the masters chosen by hand.
- ADR-0007: moving between drives becomes a verified copy + deletion of the source again.
- ADR-0014: deletion applies to clones and, in copy mode, to originals already copied.

## Corrections after the independent review (2026-10-27)

- **Bursts and camera JPGs.** A JPG that declares the same camera as the master and a camera
  `Software` is never "derived": it can only be the twin of a RAW (the 6 conditions of
  ADR-0005, including the same stem) or an independent photo, even if it has another format
  or fewer pixels. This way a shot from a burst whose RAW is not present never ends up as an
  export of another shot's RAW, and a renamed camera JPG is imported.
- **Rescaled.** If the master has an EXIF capture date, the dHash distance must be <= 3
  (previously 6); if it does not, it remains <= 6. Side-by-side review remains mandatory
  before deleting.
- **Companions.** The companion (`.xmp`, `.aae`, XML, `.thm`, `.srt`, Live Photo video) of a
  file left out does not inherit its clone class: it stays in place with the reason
  `companion_of_excluded` and is never a candidate for "Eliminar clones". Companions copied in
  copy mode are not candidates either, in any class.
- **Live Photo.** A video is a Live Photo of an image only if both have a date and differ by
  <= 3 s; without a date it is an independent video.
- **Discarded RAWs.** With a policy that keeps the JPG ("Solo el JPG", JPG only), the RAW left
  out has its own reason and class (`raw_discarded`), unchecked by default and with mandatory
  review; it is no longer presented as a "JPG gemelo" (twin JPG). Twin JPGs (`raw_twins`) are
  also now unchecked by default and require side-by-side review.
- **Existing library (drive-by-drive import).** The library's items are anchored members of
  their family: the index (`LibraryIndex`) carries, per item, its source name, EXIF capture
  with subsecond, camera, software, dimensions, dHash, format and family (database schema
  v2). In a later import, the JPG twin, the export or the rescaled version of a master that is
  already in the library are recognized as clones of that master. If the policy keeps the new
  version, it is added to the existing family with the first free label (`(export 3)` if
  `(export)` and `(export 2)` already exist), and the versions the family already has take up
  quota of `max_extras`. Only the library's masters anchor families, and what is already in the
  library never becomes a clone automatically: only what is new can be one.
