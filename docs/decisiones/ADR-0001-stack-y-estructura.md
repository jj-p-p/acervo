# ADR-0001: stack y estructura del código

Estado: aceptada. Fecha: 2026-10-27.

## Contexto

Aplicación de escritorio para Windows 11 que procesa decenas de miles de archivos, con
interfaz rica (cuadrícula de miles de miniaturas, visor, filtros). El stack preferido del
usuario es Tauri v2 + Rust + React/Vite/TypeScript, sin librerías de componentes pesadas.

## Decisión

- **Tauri 2 + React 19 + Vite + TypeScript.** Solo Windows (x64).
- **Workspace de Cargo** con tres crates además de `src-tauri`:
  - `acervo-meta`: lectura de metadatos, sin dependencias (ADR-0009).
  - `acervo-core`: toda la lógica, portable y probada con dobles de prueba.
  - `acervo-win`: integración con Windows (WIC, Shell, Windows ML, operaciones de archivo).
- La interfaz no tiene lógica de negocio: muestra el estado que entrega Rust y envía
  intenciones. Lo que sí vive en TypeScript (filtros, formato de fechas, virtualización de la
  cuadrícula) se prueba con `node --test` sin dependencias.
- Licencia MIT.

## Consecuencias

- La lógica crítica (plan, ejecución, deshacer) se prueba de punta a punta en Rust sobre
  carpetas temporales reales, sin interfaz.
- Portar a otro sistema exigiría solo reimplementar `acervo-win`.
