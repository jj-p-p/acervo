# ADR-0013: testing strategy

Status: accepted. Date: 2026-10-27.

## Decision

- **Rust unit tests** for each pure module (`acervo-meta`, and in `acervo-core`: dates, names,
  plan, dedupe, phash, faces, geo, xmp, queries). Format samples are built in the test code
  byte by byte (EXIF, TIFF, ISO-BMFF, MDPM), with no third-party binaries in the repo.
- **End-to-end in Rust** (`crates/acervo-core/tests/`): real source trees in temporary
  folders, copy and move import, duplicates with different names, RAW + JPG pairs, `00001.MTS`
  videos from two cards, same-second collisions, no date, screenshots, undo that leaves
  everything bit for bit as it was, recovery after a failure injected halfway through
  execution, date adjustment and its undo.
- **Windows integration** (`crates/acervo-win/tests/`): WIC encodes and decodes, EXIF
  orientation, no-replace copy and rename (they fail if the destination exists), time zone
  conversion, Windows ML with the real models.
- **Interface**: TypeScript logic with `node --test` (no dependencies).
- **Mutation**: `scripts/mutation-check.sh` breaks the code on purpose at critical points and
  requires some test to fail. Every new test is validated this way.
- **Manual**: `docs/03-verificacion-manual.md` with reproducible steps for the interface, the
  installer and real a6000 files.
