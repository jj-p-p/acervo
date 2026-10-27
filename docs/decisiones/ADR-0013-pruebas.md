# ADR-0013: estrategia de pruebas

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

- **Unitarias en Rust** para cada módulo puro (`acervo-meta`, y en `acervo-core`: fechas,
  nombres, plan, dedupe, phash, caras, geo, xmp, consultas). Las muestras de formatos se
  construyen en el código de prueba byte a byte (EXIF, TIFF, ISO-BMFF, MDPM), sin binarios
  ajenos en el repo.
- **De punta a punta en Rust** (`crates/acervo-core/tests/`): árboles de origen reales en
  carpetas temporales, importación copiar y mover, duplicados con distinto nombre, parejas
  RAW + JPG, videos `00001.MTS` de dos tarjetas, colisiones de segundo, sin fecha, capturas,
  deshacer que deja todo bit a bit como estaba, recuperación tras una falla inyectada a mitad
  de la ejecución, ajuste de fecha y su deshacer.
- **Integración Windows** (`crates/acervo-win/tests/`): WIC codifica y decodifica,
  orientación EXIF, copia y renombre sin reemplazo (fallan si existe), conversión de zona
  horaria, Windows ML con los modelos reales.
- **Interfaz**: lógica de TypeScript con `node --test` (sin dependencias).
- **Mutación**: `scripts/mutation-check.sh` rompe el código a propósito en puntos críticos y
  exige que alguna prueba falle. Cada prueba nueva se valida así.
- **Manual**: `docs/03-verificacion-manual.md` con pasos reproducibles para la interfaz, el
  instalador y archivos reales de la a6000.
