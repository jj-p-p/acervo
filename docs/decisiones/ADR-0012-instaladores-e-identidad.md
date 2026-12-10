# ADR-0012: installers and identity

Status: accepted. Date: 2026-10-27. Amended 2026-12-10: only the per-user NSIS installer is
shipped; the MSI target and its `wix` configuration were removed (the MSI notes below are
historical, and the `upgradeCode` stays reserved in case an MSI is ever shipped again).

## Decision

- Own icon in `branding/acervo-icon.svg`; icons generated with `pnpm tauri icon` and installer
  artwork with `branding/build-installer-art.ps1` (System.Drawing, no dependencies), the same
  as Rayao.
- **NSIS** (current user, no administrator, Spanish) and **MSI** (es-ES, per machine) with a
  fixed `upgradeCode` derived from the identifier `com.kakas.acervo`. It is never changed.
- The installer carries the ONNX models and the geographic data as resources.
- WebView2: `downloadBootstrapper` mode (it ships with Windows 11).

## Logo change (2026-10-27)

The user preferred the logo that the interface already showed in the dark theme over the
initial Polaroid: the isometric box with the inner zigzag, in orange `#e8954a` on `#141412`.
The app icon and the installer artwork now come from that shape (the same `Icon` from
`src/components/Icon.tsx`, scaled and with a stroke of 2.1 instead of 1.75 so it reads at
16 px), and `build-installer-art.ps1` uses the dark theme palette. The MSI `upgradeCode` does
not change.
