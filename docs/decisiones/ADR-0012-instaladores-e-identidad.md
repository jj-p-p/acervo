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
