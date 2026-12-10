# Rust crate vetting: 2026-10-27

Scope: direct dependencies of the workspace crates (`acervo-meta`, `acervo-core`, `acervo-win`)
and those of `src-tauri`, which arrive at integration. The review is read-only: crates.io API
(version, date, publisher, owners, license), OSV.dev (`ecosystem: crates.io`) and reading of the
`build.rs` files downloaded into `~/.cargo/registry/src/`. Reference date for the 7-day cooldown
(ADR-0002): 2026-10-27.

## Acknowledgement

`blake3`, `rusqlite` (with `libsqlite3-sys`), `serde`, `serde_json`, `thiserror` and `tempfile`
were added to `crates/acervo-core/Cargo.toml` and downloaded in phase 0 (commit `b2e9272`) after
a quick check of version, date and license, **before** this report. `windows 0.61.3` was
downloaded for the Windows ML proof of concept in a temporary folder outside the repo. It is the
same deviation that Rayao acknowledged in its audit of 2026-09-28. This report vets them after
the fact. None executed network code when compiling (see build scripts below).

## 1. Summary and verdict per direct crate

| Crate | Version | Published | License | Verdict | Short reason |
|---|---|---|---|---|---|
| `blake3` | =1.8.7 | 2026-08-20 | CC0-1.0 OR Apache-2.0 (OR ... WITH LLVM-exception) | **Accept** | BLAKE3 team (Jack O'Connor), 211 M downloads, no advisories. `build.rs` compiles SIMD assembly with `cc`, no network. |
| `rusqlite` | =0.40.2 | 2026-08-08 | MIT | **Accept** | Owners `thomcc`, `gwenn`; 137 M downloads; no advisories. |
| `libsqlite3-sys` (feature `bundled`) | 0.38.2 | 2026-08-08 | MIT (SQLite: public domain) | **Accept** | Brings the SQLite **3.53.2** amalgamation and compiles it with `cc`. `build.rs` reads environment variables and calls the compiler; it downloads nothing. `pkg-config`/`vcpkg` are only used without `bundled`. |
| `serde` | =1.0.229 | 2026-07-18 | MIT OR Apache-2.0 | **Accept** | `dtolnay` + publication through GitHub (`github:serde-rs:publish`). `build.rs` only detects the rustc version. |
| `serde_json` | =1.0.154 | 2026-10-11 | MIT OR Apache-2.0 | **Accept** | Same origin. New transitive `zmij` 1.0.23 (dtolnay, float-to-text conversion). |
| `thiserror` | =2.0.21 | 2026-09-23 | MIT OR Apache-2.0 | **Accept** | `dtolnay`; derive macro, `build.rs` only detects rustc. |
| `tempfile` (dev) | =3.27.0 | 2026-03-11 | MIT OR Apache-2.0 | **Accept** | `Stebalien`; 931 M downloads. Tests only. |
| `windows` | =0.61.3 | 2025-06-12 | MIT OR Apache-2.0 | **Accept** | Microsoft (`kennykerr`, repo `microsoft/windows-rs`). Same version used by Tauri 2: it does not duplicate the crate. Generated bindings, no network `build.rs`. |
| `tauri` | 2.12.4 | 2026-10-14 | Apache-2.0 OR MIT | **Accept with conditions** | Published by `tauri-bot` (the project's CI). Condition: do not use 2.12.5 (2026-10-21) until it is 7 days old; exact version in `src-tauri/Cargo.toml`. |
| `tauri-build` | 2.7.3 | 2026-10-14 | Apache-2.0 OR MIT | **Accept with conditions** | Same (2.7.4 is from 2026-10-21). Its `build.rs` generates the manifest and the Windows resources; it does not download. |
| `tauri-plugin-dialog` | 2.8.3 | 2026-10-14 | Apache-2.0 OR MIT | **Accept** | Folder selection. Repo `tauri-apps/plugins-workspace`. |
| `tauri-plugin-opener` | 2.7.2 | 2026-10-14 | Apache-2.0 OR MIT | **Accept with conditions** | Condition: restricted permissions in `capabilities` (only open library paths and reveal in Explorer; no URLs). |
| `tauri-plugin-single-instance` | 2.5.4 | 2026-10-14 | Apache-2.0 OR MIT | **Accept** | Prevents two instances writing to the same database. |

OSV.dev returns no advisories for any of those versions (query of 2026-10-27).

The `3.0.0-alpha.*` versions of Tauri and plugins (2026-10-14) are **not** used: they are alpha.

## 2. Current transitive dependencies (phase 0 `Cargo.lock`)

53 crates.io packages. Of these, only those not specific to another platform are compiled on
Windows: `rustix`, `linux-raw-sys`, `libc`, `errno`, `wasm-bindgen*`, `js-sys`, `bumpalo`,
`r-efi`, `sqlite-wasm-rs`, `rsqlite-vfs` and `hashbrown 0.16` appear in the lock only for Linux,
WASM or UEFI targets and are never downloaded or compiled here.

Build scripts that do run on Windows: `blake3`, `libsqlite3-sys`, `getrandom`, `proc-macro2`,
`quote`, `serde`, `serde_core`, `serde_json`, `thiserror`, `zmij`. They were read: they detect
the rustc version or target features and, in `blake3` and `libsqlite3-sys`, invoke the C
compiler through `cc`. None opens connections or runs downloaded binaries.

No advisories in OSV for `cc 1.10.0`, `rustix 1.1.6`, `smallvec 1.16.4`, `getrandom 0.4.3`,
`zmij 1.0.23`, `hashbrown 0.17.1`, `hashlink 0.12.2`.

## 3. Cooldown (`scripts/cargo-cooldown.py`)

Result in report mode on the phase 0 `Cargo.lock`:

| Crate | Locked version | Age | Downgrades to |
|---|---|---|---|
| `cc` | 1.10.0 | 4.5 days | 1.9.0 |
| `rustix` | 1.1.6 | 0.8 days | 1.1.5 |
| `smallvec` | 1.16.4 | 4.1 days | 1.16.3 |

All three are transitive (`cc` from `blake3`/`libsqlite3-sys`; `rustix` from `tempfile` on Unix
only; `smallvec` from the `hashlink` chain). **Action**: at integration, after adding Tauri and
merging the branches, run `python -I scripts/cargo-cooldown.py --apply` on the final lock and
re-run the tests. It is not applied now so as not to edit the shared lockfile while the tracks
work in parallel.

## 4. Pending for integration

- When adding `tauri` and the plugins, the lock will grow to several hundred crates (WebView2,
  `tao`, `wry`, `serde_with`, `image` for build-time icons...). Repeat step 3 and one OSV batch
  query of the full lock (`/v1/querybatch`) and append the result here.
- Pin the Tauri versions in the table with `=`.
