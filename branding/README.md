# Identidad de Acervo

Ver `docs/decisiones/ADR-0012-instaladores-e-identidad.md`.

| Archivo | Qué es |
|---|---|
| `acervo-icon.svg` | Fuente del ícono: la caja isométrica con zigzag del logo de la interfaz (`Icon name="logo"`), en el naranja del tema oscuro `#e8954a` sobre `#141412`. Trazo algo más grueso que en la interfaz para que se lea en 16 px. Elegido por el usuario el 2026-10-27. |
| `acervo-icon-1024.png` | El SVG rasterizado a 1024x1024 con fondo transparente. Es la entrada de `tauri icon` y del arte de los instaladores. |
| `build-installer-art.ps1` | Genera `installer/*.bmp` con System.Drawing (incluido en Windows PowerShell 5.1). |
| `installer/` | Cabecera y barra lateral de NSIS; banner y fondo del diálogo de WiX (MSI). |

## Regenerar

Si cambia el SVG, desde la raíz del repo:

```powershell
# 1. Rasterizar con Edge sin interfaz (viene con Windows): sin dependencias nuevas.
& "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --headless=new --disable-gpu `
  --hide-scrollbars --default-background-color=00000000 --window-size=1024,1024 `
  --screenshot="$PWD\branding\acervo-icon-1024.png" "file:///$($PWD -replace '\\','/')/branding/acervo-icon.svg"

# 2. Íconos de la app (src-tauri/icons). Borrar luego icons/android e icons/ios: solo Windows.
pnpm tauri icon branding/acervo-icon-1024.png

# 3. Imágenes de los instaladores.
& .\branding\build-installer-art.ps1
```
