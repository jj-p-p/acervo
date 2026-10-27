# ADR-0012: instaladores e identidad

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

- Ícono propio en `branding/acervo-icon.svg`; íconos generados con `pnpm tauri icon` y arte de
  los instaladores con `branding/build-installer-art.ps1` (System.Drawing, sin dependencias),
  igual que Rayao.
- **NSIS** (usuario actual, sin administrador, español) y **MSI** (es-ES, por máquina) con
  `upgradeCode` fijo derivado del identificador `com.kakas.acervo`. No se cambia nunca.
- El instalador lleva los modelos ONNX y los datos geográficos como recursos.
- WebView2: modo `downloadBootstrapper` (viene con Windows 11).

## Cambio de logo (2026-10-27)

El usuario prefirió el logo que ya mostraba la interfaz en tema oscuro antes que la Polaroid
inicial: la caja isométrica con el zigzag interior, en naranja `#e8954a` sobre `#141412`. El
ícono de la app y el arte de los instaladores salen ahora de ese trazado (mismo `Icon` de
`src/components/Icon.tsx`, escalado y con trazo de 2,1 en vez de 1,75 para leerse en 16 px),
y `build-installer-art.ps1` usa la paleta del tema oscuro. El `upgradeCode` del MSI no cambia.
