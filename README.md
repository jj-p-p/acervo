# Acervo

[![CI](https://github.com/jj-p-p/acervo/actions/workflows/ci.yml/badge.svg)](https://github.com/jj-p-p/acervo/actions/workflows/ci.yml)
[![CodeQL](https://github.com/jj-p-p/acervo/actions/workflows/codeql.yml/badge.svg)](https://github.com/jj-p-p/acervo/actions/workflows/codeql.yml)
[![Release](https://img.shields.io/github/v/release/jj-p-p/acervo)](https://github.com/jj-p-p/acervo/releases/latest)

A local, offline photo and video organizer for Windows. It gathers photos and videos scattered
across many folders and drives into a single library organized by date
(`YYYY/MM/YYYY-MM-DD hh.mm.ss.ext`), discards exact duplicates using a byte-by-byte comparison,
keeps the RAW file when a RAW + JPG pair exists, and lets you tag, rate, recognize faces and
filter by person, place, camera or date. It never writes inside a photo or video file: new
metadata goes to a SQLite database and to a sidecar `.xmp` file.

Acervo is a desktop application built with Tauri v2, Rust and React/TypeScript. The user
interface is in Spanish by design; the code, the documentation and this README are in English.

Full vision in [`docs/00-vision.md`](docs/00-vision.md).

## Download

[![Download Acervo](https://img.shields.io/github/v/release/jj-p-p/acervo?label=Download&style=for-the-badge)](https://github.com/jj-p-p/acervo/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/jj-p-p/acervo/total?style=for-the-badge)](https://github.com/jj-p-p/acervo/releases)

Download `Acervo_<version>_x64-setup.exe` from the [latest release](https://github.com/jj-p-p/acervo/releases/latest)
and run it: it installs for the current user, without administrator rights (see Requirements).

The installer is not code-signed, so Windows SmartScreen may say "Windows protected your PC":
choose "More info" and then "Run anyway". Before that you can check the file:

- its SHA-256 is listed in the release notes and in `SHA256SUMS.txt`
  (`Get-FileHash .\Acervo_<version>_x64-setup.exe`);
- it carries a GitHub build provenance attestation, which proves it was built by this
  repository's release workflow from the tagged commit:
  `gh attestation verify Acervo_<version>_x64-setup.exe --repo jj-p-p/acervo`.

Security problems: see [SECURITY.md](SECURITY.md).

## Guarantees

- **Plan before action**: everything is analyzed first, the user reviews the plan, and the disk
  is touched only after confirmation.
- **Files are never overwritten**, and every copy is verified by re-reading the destination.
- **Journal and undo** for every import and every date adjustment.
- **Nothing is deleted** except in *Liberar espacio* (Free up space), in two steps, with a
  double byte-by-byte verification and explicit confirmation
  ([ADR-0014](docs/decisiones/ADR-0014-liberar-espacio.md)).
- **Nothing leaves the PC**: no telemetry and no cloud services.

## Requirements

- Windows 11 x64 (WebView2 included). Thumbnails for RAW, HEIC and WebP use Microsoft's codec
  extensions (Raw Image Extension, HEIF Image Extension, WebP Image Extension).
- To build: stable Rust (MSVC), Node 24, pnpm 11, Python 3 (standard library only, for the
  scripts).

## Build, run and test

```powershell
pnpm install                              # supply-chain policy: pnpm-workspace.yaml
python -I scripts/fetch-models.py         # ONNX face models, verified by SHA-256
cargo test --workspace                    # Rust tests (unit, end-to-end, Windows)
cargo test --workspace -- --include-ignored   # also the hardware tests (GPU, Media Foundation, symlinks)
pnpm test                                 # UI logic with node --test
bash scripts/mutation-check.sh            # mutation check: every mutation must be detected
pnpm tauri dev                            # app in development mode
pnpm tauri build                          # per-user NSIS setup (.exe)
```

Tests that need hardware (a GPU with a D3D11 video processor, the Media Foundation encoders,
permission to create symbolic links) are `#[ignore]`d with the requirement in the reason, so CI
reports them as ignored instead of passing them. They never skip themselves: run them with
`--include-ignored` on a machine that has the hardware (symbolic links need Developer Mode or an
administrator shell) before every release.

Run `bash` commands from Git Bash at the repository root. `pnpm test` runs
`node --test "src/**/*.test.ts"` (see the `scripts` section of `package.json`).

`scripts/mutation-check.sh` breaks the code on purpose, requires a test to fail, and reverts
each change; it refuses to start if the working tree has uncommitted changes. The mutations
live in `scripts/mutations/*.sh`. `MUTATION_FILTER=<regex>` runs only the mutations whose label
matches, and `MUTATION_FILES=<glob>` runs only those files.

The end-to-end walkthrough of the real app (`powershell -File scripts\e2e\run.ps1 -Exe
target\release\Acervo.exe`) and the rest of the manual checks are described in
[`docs/03-verificacion-manual.md`](docs/03-verificacion-manual.md).

`python -I scripts/cargo-cooldown.py` checks that no `Cargo.lock` version is yanked or younger
than 7 days (`--apply` fixes the lock); the release workflow runs it and refuses to publish
otherwise. `python -I scripts/build-geo.py` regenerates the offline
geocoding data in `resources/geo/` ([ADR-0011](docs/decisiones/ADR-0011-geocodificacion-sin-conexion.md)).

## Project layout

| Path | Contents |
|---|---|
| `crates/acervo-meta` | In-house metadata reader, dependency-free (EXIF, RAW, HEIF, MP4/MOV, AVCHD, AVI...). |
| `crates/acervo-core` | Portable logic: scanning, duplicates, dates, names, plan, journaled execution, database, search, XMP, faces, places. |
| `crates/acervo-win` | Windows integration: WIC, Shell thumbnails, Windows ML, no-replace copies and renames. |
| `src-tauri` | Tauri shell: commands, background jobs, `acervo://` protocol. |
| `src` | React + TypeScript interface, with no component libraries. |
| `resources` | Geographic data (GeoNames, CLDR) and ONNX models (downloaded). |
| `branding` | Icon and installer artwork. |
| `scripts` | Model download, geographic data, Cargo cooldown, mutation check and end-to-end walkthrough. |
| `docs` | Vision, architecture, plan, manual verification, decisions (ADRs) and dependency vetting. |

## Documentation

- [Vision](docs/00-vision.md)
- [Architecture](docs/01-arquitectura.md) and [plan](docs/02-plan.md)
- [Manual verification](docs/03-verificacion-manual.md)
- [Decisions (ADRs)](docs/decisiones/)
- [Dependency vetting](docs/seguridad/)

Note: file and folder names under `docs/` are in Spanish and have been kept as they are so
that existing links keep working; the content is in English.

## License

MIT, see [`LICENSE`](LICENSE). Third-party data and models in
[`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).
