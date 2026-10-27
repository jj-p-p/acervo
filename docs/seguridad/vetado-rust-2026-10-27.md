# Vetado de crates Rust: 2026-10-27

Alcance: dependencias directas de los crates del workspace (`acervo-meta`, `acervo-core`,
`acervo-win`) y las de `src-tauri`, que llegan en la integración. La revisión es de solo
lectura: API de crates.io (versión, fecha, publicador, dueños, licencia), OSV.dev
(`ecosystem: crates.io`) y lectura de los `build.rs` descargados en
`~/.cargo/registry/src/`. Fecha de referencia para el cooldown de 7 días (ADR-0002):
2026-10-27.

## Reconocimiento

`blake3`, `rusqlite` (con `libsqlite3-sys`), `serde`, `serde_json`, `thiserror` y
`tempfile` se agregaron a `crates/acervo-core/Cargo.toml` y se descargaron en la fase 0
(commit `b2e9272`) tras una comprobación rápida de versión, fecha y licencia, **antes** de este
informe. `windows 0.61.3` se descargó para la prueba de concepto de Windows ML en una carpeta
temporal fuera del repo. Es el mismo desvío que reconoció Rayao en su auditoría del
2026-09-28. Este informe los veta a posteriori. Ninguno ejecutó código de red al compilar
(ver build scripts más abajo).

## 1. Resumen y veredicto por crate directo

| Crate | Versión | Publicada | Licencia | Veredicto | Motivo corto |
|---|---|---|---|---|---|
| `blake3` | =1.8.7 | 2026-08-20 | CC0-1.0 OR Apache-2.0 (OR … WITH LLVM-exception) | **Aceptar** | Equipo BLAKE3 (Jack O'Connor), 211 M descargas, sin advisories. `build.rs` compila ensamblador SIMD con `cc`, sin red. |
| `rusqlite` | =0.40.2 | 2026-08-08 | MIT | **Aceptar** | Dueños `thomcc`, `gwenn`; 137 M descargas; sin advisories. |
| `libsqlite3-sys` (feature `bundled`) | 0.38.2 | 2026-08-08 | MIT (SQLite: dominio público) | **Aceptar** | Trae el amalgamado de SQLite **3.53.2** y lo compila con `cc`. `build.rs` lee variables de entorno y llama al compilador; no descarga nada. `pkg-config`/`vcpkg` solo se usan sin `bundled`. |
| `serde` | =1.0.229 | 2026-07-18 | MIT OR Apache-2.0 | **Aceptar** | `dtolnay` + publicación por GitHub (`github:serde-rs:publish`). `build.rs` solo detecta la versión de rustc. |
| `serde_json` | =1.0.154 | 2026-10-11 | MIT OR Apache-2.0 | **Aceptar** | Mismo origen. Nuevo transitivo `zmij` 1.0.23 (dtolnay, conversión de flotantes a texto). |
| `thiserror` | =2.0.21 | 2026-09-23 | MIT OR Apache-2.0 | **Aceptar** | `dtolnay`; macro de derivación, `build.rs` solo detecta rustc. |
| `tempfile` (dev) | =3.27.0 | 2026-03-11 | MIT OR Apache-2.0 | **Aceptar** | `Stebalien`; 931 M descargas. Solo en pruebas. |
| `windows` | =0.61.3 | 2025-06-12 | MIT OR Apache-2.0 | **Aceptar** | Microsoft (`kennykerr`, repo `microsoft/windows-rs`). Misma versión que usa Tauri 2: no duplica el crate. Bindings generados, sin `build.rs` de red. |
| `tauri` | 2.12.4 | 2026-10-14 | Apache-2.0 OR MIT | **Aceptar con condiciones** | Publicado por `tauri-bot` (CI del proyecto). Condición: no usar 2.12.5 (2026-10-21) hasta que cumpla 7 días; versión exacta en `src-tauri/Cargo.toml`. |
| `tauri-build` | 2.7.3 | 2026-10-14 | Apache-2.0 OR MIT | **Aceptar con condiciones** | Ídem (2.7.4 es del 2026-10-21). Su `build.rs` genera el manifiesto y los recursos de Windows; no descarga. |
| `tauri-plugin-dialog` | 2.8.3 | 2026-10-14 | Apache-2.0 OR MIT | **Aceptar** | Selección de carpetas. Repo `tauri-apps/plugins-workspace`. |
| `tauri-plugin-opener` | 2.7.2 | 2026-10-14 | Apache-2.0 OR MIT | **Aceptar con condiciones** | Condición: permisos restringidos en `capabilities` (solo abrir rutas de la biblioteca y revelar en el Explorador; nada de URLs). |
| `tauri-plugin-single-instance` | 2.5.4 | 2026-10-14 | Apache-2.0 OR MIT | **Aceptar** | Evita dos instancias escribiendo en la misma base. |

OSV.dev no devuelve advisories para ninguna de esas versiones (consulta del 2026-10-27).

Las versiones `3.0.0-alpha.*` de Tauri y plugins (2026-10-14) **no** se usan: son alfa.

## 2. Transitivos actuales (`Cargo.lock` de la fase 0)

53 paquetes de crates.io. De ellos, solo se compilan en Windows los que no son de otra
plataforma: `rustix`, `linux-raw-sys`, `libc`, `errno`, `wasm-bindgen*`, `js-sys`,
`bumpalo`, `r-efi`, `sqlite-wasm-rs`, `rsqlite-vfs` y `hashbrown 0.16` aparecen en el lock
solo por objetivos Linux, WASM o UEFI y nunca se descargan ni compilan aquí.

Build scripts que sí corren en Windows: `blake3`, `libsqlite3-sys`, `getrandom`, `proc-macro2`,
`quote`, `serde`, `serde_core`, `serde_json`, `thiserror`, `zmij`. Se leyeron: detectan la
versión de rustc o características del destino y, en `blake3` y `libsqlite3-sys`, invocan el
compilador C mediante `cc`. Ninguno abre conexiones ni ejecuta binarios descargados.

Sin advisories en OSV para `cc 1.10.0`, `rustix 1.1.6`, `smallvec 1.16.4`, `getrandom 0.4.3`,
`zmij 1.0.23`, `hashbrown 0.17.1`, `hashlink 0.12.2`.

## 3. Cooldown (`scripts/cargo-cooldown.py`)

Resultado en modo reporte sobre el `Cargo.lock` de la fase 0:

| Crate | Versión bloqueada | Edad | Baja a |
|---|---|---|---|
| `cc` | 1.10.0 | 4,5 días | 1.9.0 |
| `rustix` | 1.1.6 | 0,8 días | 1.1.5 |
| `smallvec` | 1.16.4 | 4,1 días | 1.16.3 |

Los tres son transitivos (`cc` de `blake3`/`libsqlite3-sys`; `rustix` de `tempfile` solo en
Unix; `smallvec` de la cadena de `hashlink`). **Acción**: en la integración, después de
agregar Tauri y fusionar las ramas, ejecutar `python -I scripts/cargo-cooldown.py --apply`
sobre el lock final y volver a correr las pruebas. No se aplica ahora para no editar el
lockfile compartido mientras las pistas trabajan en paralelo.

## 4. Pendiente para la integración

- Al agregar `tauri` y los plugins, el lock crecerá a varios cientos de crates (WebView2,
  `tao`, `wry`, `serde_with`, `image` para íconos de compilación…). Repetir el paso 3 y una
  consulta OSV por lote del lock completo (`/v1/querybatch`) y anexar el resultado aquí.
- Fijar las versiones de Tauri de la tabla con `=`.
