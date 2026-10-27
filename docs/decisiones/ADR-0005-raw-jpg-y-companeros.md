# ADR-0005: parejas RAW + JPG y archivos compañeros

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

**Pareja RAW + JPG**: un JPG (o HEIC/HIF) es gemelo de un RAW si se cumplen todas:

1. Misma raíz de nombre sin distinguir mayúsculas (`DSC01234.ARW` / `DSC01234.JPG`), en
   cualquier carpeta.
2. Misma fecha de captura EXIF al segundo, presente en ambos.
3. Misma cámara (marca y modelo) si ambos la declaran.
4. El `Software` del JPG falta o es igual al del RAW. Si difiere (por ejemplo, un JPG
   exportado desde Lightroom con el mismo nombre), es una edición: no es gemelo y se importa.

Se conserva el RAW. El JPG gemelo no entra a la biblioteca (modo copiar) o va a cuarentena
(modo mover), con motivo `gemelo_raw` en el informe. Si el mismo RAW tiene varios JPG
gemelos (copias idénticas en varias carpetas), todos quedan fuera.

**Compañeros** (siguen el destino de su medio principal y toman su raíz de nombre):

| Compañero | Regla |
|---|---|
| `C0001M01.XML` (Sony XAVC S) | misma carpeta, raíz del video + `M01` |
| `.THM` | misma carpeta y raíz |
| `.AAE` (ediciones de Apple) | misma carpeta y raíz |
| `.xmp` previo (Lightroom, darktable) | misma carpeta, `raiz.xmp` o `nombre.ext.xmp`; si hay RAW y JPG con la misma raíz, va con el RAW |
| `.SRT` (telemetría DJI) | misma carpeta y raíz |
| Video de Live Photo (`.MOV`/`.MP4`) | misma carpeta y raíz que una imagen no RAW, diferencia de fecha ≤ 3 s o sin fecha |

Un compañero huérfano (sin medio) no se importa ni se toca.
