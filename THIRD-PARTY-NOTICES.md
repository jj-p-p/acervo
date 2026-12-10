# Third-party notices

Acervo is distributed under the MIT license (`LICENSE`). It includes or uses the following
third-party components.

## Data and models included in the installer

| Component | Source | License | Details |
|---|---|---|---|
| YuNet `face_detection_yunet_2023mar.onnx` | OpenCV Zoo, Shiqi Yu | MIT | `resources/models/LICENSES.md` |
| SFace `face_recognition_sface_2021dec.onnx` | OpenCV Zoo, Yaoyao Zhong; conversion by Chengrui Wang | Apache-2.0 | `resources/models/LICENSES.md` |
| Cities (`resources/geo/cities.tsv`) | GeoNames `cities15000`, `admin1CodesASCII` | CC BY 4.0 | `resources/geo/ATTRIBUTION.md` |
| Country names (`resources/geo/countries-es.tsv`) | Unicode CLDR 48.0.0 | Unicode License v3 | `resources/geo/ATTRIBUTION.md` |

Attribution required by CC BY 4.0: city data © GeoNames (https://www.geonames.org/),
https://creativecommons.org/licenses/by/4.0/. Only name, region, country and coordinates
rounded to 4 decimals are kept.

## Rust crates (linked into the executable)

| Crate | License |
|---|---|
| `tauri`, `tauri-build`, `tauri-plugin-dialog`, `tauri-plugin-opener`, `tauri-plugin-single-instance` | Apache-2.0 OR MIT |
| `windows` (Microsoft) | MIT OR Apache-2.0 |
| `rusqlite`, `libsqlite3-sys` | MIT |
| SQLite (amalgamation bundled by `libsqlite3-sys`) | Public domain |
| `blake3` | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception |
| `serde`, `serde_json`, `thiserror` | MIT OR Apache-2.0 |

The full list of transitive crates is in `Cargo.lock`; its vetting is in
`docs/seguridad/vetado-rust-2026-10-27.md`.

## npm packages (included in the interface)

| Package | License |
|---|---|
| `react`, `react-dom` | MIT |
| `@tauri-apps/api`, `@tauri-apps/plugin-dialog`, `@tauri-apps/plugin-opener` | Apache-2.0 OR MIT |

The build tools (Vite, TypeScript, `@vitejs/plugin-react`, `@tauri-apps/cli`) are not
distributed with the app. Vetting in `docs/seguridad/`.

## System components (not included)

Acervo uses Windows components that it does not redistribute: Windows Imaging Component, the
Microsoft codec extensions (Raw Image Extension, HEIF, WebP), Media Foundation, Windows ML
(`Windows.AI.MachineLearning`) and WebView2.
