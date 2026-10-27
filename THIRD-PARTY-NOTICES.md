# Avisos de terceros

Acervo se distribuye bajo la licencia MIT (`LICENSE`). Incluye o usa los siguientes
componentes de terceros.

## Datos y modelos incluidos en el instalador

| Componente | Origen | Licencia | Detalle |
|---|---|---|---|
| YuNet `face_detection_yunet_2023mar.onnx` | OpenCV Zoo, Shiqi Yu | MIT | `resources/models/LICENSES.md` |
| SFace `face_recognition_sface_2021dec.onnx` | OpenCV Zoo, Yaoyao Zhong; conversión de Chengrui Wang | Apache-2.0 | `resources/models/LICENSES.md` |
| Ciudades (`resources/geo/cities.tsv`) | GeoNames `cities15000`, `admin1CodesASCII` | CC BY 4.0 | `resources/geo/ATTRIBUTION.md` |
| Nombres de países (`resources/geo/countries-es.tsv`) | Unicode CLDR 48.0.0 | Unicode License v3 | `resources/geo/ATTRIBUTION.md` |

Atribución requerida por CC BY 4.0: datos de ciudades © GeoNames (https://www.geonames.org/),
https://creativecommons.org/licenses/by/4.0/. Se conservan solo nombre, región, país y
coordenadas redondeadas a 4 decimales.

## Crates de Rust (enlazados en el ejecutable)

| Crate | Licencia |
|---|---|
| `tauri`, `tauri-build`, `tauri-plugin-dialog`, `tauri-plugin-opener`, `tauri-plugin-single-instance` | Apache-2.0 OR MIT |
| `windows` (Microsoft) | MIT OR Apache-2.0 |
| `rusqlite`, `libsqlite3-sys` | MIT |
| SQLite (amalgamado incluido por `libsqlite3-sys`) | Dominio público |
| `blake3` | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception |
| `serde`, `serde_json`, `thiserror` | MIT OR Apache-2.0 |

La lista completa de crates transitivos está en `Cargo.lock`; su vetado, en
`docs/seguridad/vetado-rust-2026-10-27.md`.

## Paquetes npm (incluidos en la interfaz)

| Paquete | Licencia |
|---|---|
| `react`, `react-dom` | MIT |
| `@tauri-apps/api`, `@tauri-apps/plugin-dialog`, `@tauri-apps/plugin-opener` | Apache-2.0 OR MIT |

Las herramientas de compilación (Vite, TypeScript, `@vitejs/plugin-react`, `@tauri-apps/cli`)
no se distribuyen con la app. Vetado en `docs/seguridad/`.

## Componentes del sistema (no incluidos)

Acervo usa componentes de Windows que no redistribuye: Windows Imaging Component, las
extensiones de códec de Microsoft (Raw Image Extension, HEIF, WebP), Media Foundation,
Windows ML (`Windows.AI.MachineLearning`) y WebView2.
