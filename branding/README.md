# Acervo identity

See `docs/decisiones/ADR-0012-instaladores-e-identidad.md`.

| File | What it is |
|---|---|
| `acervo-icon.svg` | Icon source: the isometric box with a zigzag from the interface logo (`Icon name="logo"`), in the dark theme orange `#e8954a` on `#141412`. Stroke slightly thicker than in the interface so it reads at 16 px. Chosen by the owner on 2026-10-27. |
| `acervo-icon-1024.png` | The SVG rasterized at 1024x1024 with a transparent background. It is the input for `tauri icon` and for the installer artwork. |
| `build-installer-art.ps1` | Generates `installer/*.bmp` with System.Drawing (included in Windows PowerShell 5.1). |
| `installer/` | NSIS header and sidebar; WiX (MSI) dialog banner and background. |

## Regenerate

If the SVG changes, from the repository root:

```powershell
# 1. Rasterize with headless Edge (ships with Windows): no new dependencies.
& "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --headless=new --disable-gpu `
  --hide-scrollbars --default-background-color=00000000 --window-size=1024,1024 `
  --screenshot="$PWD\branding\acervo-icon-1024.png" "file:///$($PWD -replace '\\','/')/branding/acervo-icon.svg"

# 2. App icons (src-tauri/icons). Then delete icons/android and icons/ios: Windows only.
pnpm tauri icon branding/acervo-icon-1024.png

# 3. Installer images.
& .\branding\build-installer-art.ps1
```
