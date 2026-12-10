# ADR-0006: date resolution and time zone

Status: accepted. Date: 2026-10-27.

## Decision

The name uses the **local wall-clock time of the moment of capture**, the one the camera
displayed.

| Source | Base | Treatment |
|---|---|---|
| EXIF `DateTimeOriginal`, if missing `CreateDate` | local | as is |
| Sony XAVC S XML `CreationDate` | local with offset | the wall-clock time is taken |
| AVCHD `.MTS`: MDPM block of the H.264 SEI | local | as is (what the a6000 uses) |
| `com.apple.quicktime.creationdate` | local with offset | wall-clock time |
| QuickTime/MP4 `mvhd` | UTC since 1904 | converted with the Windows time zone rules in force on that date |
| AVI `IDIT` | local | as is |
| Name with date and time | local | as is |
| Name with date + modification time on the same day | local | modification time converted to local |
| Name with date only, no modification on the same day | local | the day at 00:00:00 (source `file_name_date_only`) |
| Modification time only | n/a | does not name: `Sin fecha/`, left as a suggestion |

Invalid dates (`0000:00:00`, years before 1970 or later than the system clock plus one day,
out-of-range fields) are discarded as evidence. An `mvhd` with value 0 too.

**Wrongly configured clocks**: the user can adjust the date of a selection in the library
(add or subtract an offset, or set a date for items without a date). The adjustment renames
the files with their companions, is recorded in the journal (it can be undone) and is
recorded in the `.xmp` (`exif:DateTimeOriginal`) without touching the original.

## Amendment (2026-10-29): name with date only

**Context.** WhatsApp files (`IMG-20201120-WA0015.jpg`, `VID-20220607-WA0058.mp4`) carry the
day in the name but not the time. Previously they were only used if some copy had the
modification date of the same day; backup copies almost never preserve it, so they ended up
in `Sin fecha/` (125 images and 9 videos in the user's library).

**Decision.**

- A new level after "name with date + modification time on the same day": a name with a valid
  date without a time gives that day at 00:00:00, with source `file_name_date_only` ("día del
  nombre del archivo (sin hora)", meaning "day from the file name (no time)", in the
  interface). The previous level keeps its priority: if some copy has the modification on the
  same day, that one gives the time. Among identical copies the oldest plausible date wins,
  as in the other levels. The suggestion based on modification time stays the same, as a last
  resort.
- The same validity rules: years outside 1970-2100 when reading the name (`VID_90840331_...`)
  or later than the system clock plus one day (`VID_20310707_...`) are not a date, and the
  file remains without a date.
- Several items on the same day end up as `YYYY-MM-DD 00.00.00`, `_2`, `_3`... in the order
  of their original name (`WA0015` before `WA0016`): the plan sorts ties by file name before
  the full path.

**Fixing what is already in the library.** The date adjustment adds the option "Usar la fecha
del nombre del archivo" (Use the date from the file name) (`DateAdjustment::FromName`). It
takes the stored original name of each item (`items.original_name`) and applies
`dates::from_filename`: date and time if the name carries them (source `file_name`), or the
day at 00:00:00 (source `file_name_date_only`). It uses the same mechanism as the other
adjustments: renaming with companions and `.xmp`, journal and undo from History. Items whose
name does not carry a valid and plausible date are reported as a problem and not touched. In
a version family (ADR-0016) the date from the master's name rules and the family moves
together. Those on the same day receive the suffixes in the order of their original name. An
offset or a fixed date keep recording the `manual` source. As when importing with the date
from the name, the `.xmp` does not record `exif:DateTimeOriginal`: that annotation is
reserved for manual dates.

The interface shows a preview computed by the core (`items_adjust_preview`) and, if the view
is filtered to "Sin fecha", the dialog opens with this option so it can be applied to all of
them at once.
