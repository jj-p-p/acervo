# Acervo

Organizador de fotos y videos para Windows, local y sin conexión. Reúne fotos y videos
repartidos en muchas carpetas y discos en una sola biblioteca ordenada por fecha
(`AAAA/MM/AAAA-MM-DD hh.mm.ss.ext`), descarta duplicados exactos con comparación byte a byte,
conserva el RAW cuando hay pareja RAW + JPG, y permite etiquetar, calificar, reconocer caras y
filtrar por persona, lugar, cámara o fecha. Nunca escribe dentro de un archivo de foto o video:
los metadatos nuevos van a una base SQLite y a un `.xmp` pareja.

Visión completa en [`docs/00-vision.md`](docs/00-vision.md).

## Garantías

- **Plan antes que acción**: se analiza todo, el usuario revisa el plan y recién al confirmar
  se toca el disco.
- **Nunca se sobrescribe** un archivo y toda copia se verifica releyendo el destino.
- **Diario y deshacer** para cada importación y cada ajuste de fecha.
- **Nada se elimina** salvo en *Liberar espacio*, en dos pasos, con doble verificación byte a
  byte y confirmación explícita ([ADR-0014](docs/decisiones/ADR-0014-liberar-espacio.md)).
- **Nada sale del PC**: sin telemetría ni servicios en la nube.

## Requisitos

- Windows 11 x64 (WebView2 incluido). Las miniaturas de RAW, HEIC y WebP usan las extensiones
  de códec de Microsoft (Raw Image Extension, HEIF Image Extension, WebP Image Extension).
- Para compilar: Rust estable (MSVC), Node 24, pnpm 11, Python 3 (solo biblioteca estándar,
  para los scripts).

## Compilar y probar

```powershell
pnpm install                              # política anti supply-chain: pnpm-workspace.yaml
python -I scripts/fetch-models.py         # modelos ONNX de caras, verificados por SHA-256
cargo test --workspace                    # pruebas de Rust (unitarias, de punta a punta, Windows)
pnpm test                                 # lógica de la interfaz con node --test
bash scripts/mutation-check.sh            # prueba de mutación: cada mutación debe detectarse
pnpm tauri dev                            # app en modo desarrollo
pnpm tauri build                          # instaladores NSIS (.exe) y MSI
```

Antes de cada release: `python -I scripts/cargo-cooldown.py` (ninguna versión de
`Cargo.lock` con menos de 7 días; `--apply` corrige el lock).

## Estructura

| Ruta | Contenido |
|---|---|
| `crates/acervo-meta` | Lector de metadatos propio, sin dependencias (EXIF, RAW, HEIF, MP4/MOV, AVCHD, AVI…). |
| `crates/acervo-core` | Lógica portable: escaneo, duplicados, fechas, nombres, plan, ejecución con diario, base, búsqueda, XMP, caras, lugares. |
| `crates/acervo-win` | Integración con Windows: WIC, miniaturas del Shell, Windows ML, copias y renombres sin reemplazo. |
| `src-tauri` | Shell de Tauri: comandos, trabajos en segundo plano, protocolo `acervo://`. |
| `src` | Interfaz React + TypeScript, sin librerías de componentes. |
| `resources` | Datos geográficos (GeoNames, CLDR) y modelos ONNX (descargados). |
| `branding` | Ícono y arte de los instaladores. |
| `scripts` | Descarga de modelos, datos geográficos, cooldown de Cargo y prueba de mutación. |
| `docs` | Visión, arquitectura, plan, verificación manual, decisiones (ADR) y vetado de dependencias. |

## Documentación

- [Arquitectura](docs/01-arquitectura.md) y [plan](docs/02-plan.md)
- [Decisiones](docs/decisiones/)
- [Vetado de dependencias](docs/seguridad/)

## Licencia

MIT, ver [`LICENSE`](LICENSE). Datos y modelos de terceros en
[`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).
