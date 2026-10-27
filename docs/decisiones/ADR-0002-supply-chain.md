# ADR-0002: postura anti supply-chain

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

Misma política que Rayao y MiniMnst:

- **pnpm** con `pnpm-workspace.yaml` (`minimumReleaseAge: 10080`, `allowBuilds: {}`) y un
  `.npmrc` del repo igual al de usuario (`min-release-age=7`, `ignore-scripts=true`,
  `save-exact=true`), por si alguien usa npm por inercia.
- **Cargo**: `scripts/cargo-cooldown.py` (adaptado de Rayao) verifica que ninguna versión de
  `Cargo.lock` tenga menos de 7 días; con `--apply` baja las que no cumplan.
- **Vetar antes de instalar**: cada dependencia nueva tiene veredicto en `docs/seguridad/`.
  Versiones exactas (`=x.y.z`) en los `Cargo.toml` para las dependencias directas.
- **Mínimo de dependencias**: la decodificación de imágenes, la inferencia y las operaciones
  de archivo usan APIs de Windows a través del crate `windows` de Microsoft (ya presente por
  Tauri). El lector de metadatos es propio.
- **Recursos binarios** (modelos ONNX) se descargan con `scripts/fetch-models.py`, que
  verifica el SHA-256 fijado en el script, y no se versionan en git.

## Consecuencias

Una versión recién publicada tarda al menos siete días en poder entrar.
