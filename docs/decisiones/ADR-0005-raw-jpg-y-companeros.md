# ADR-0005: parejas RAW + JPG y archivos compañeros

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

**Pareja RAW + JPG** (endurecida el 2026-10-27, ver ADR-0014): un JPG (o HEIC/HIF) es gemelo
de un RAW solo si se cumplen todas. Puede haber varias fotos distintas llamadas `_DSC0003`.

1. Misma raíz de nombre sin distinguir mayúsculas, en cualquier carpeta.
2. Misma fecha de captura EXIF al segundo, presente en ambos; mismo subsegundo si ambos lo
   tienen.
3. Misma marca y modelo, presentes en ambos.
4. Mismo número de serie del cuerpo si ambos lo tienen.
5. `Software` del JPG ausente o igual al del RAW (si difiere, es una edición).
6. Misma imagen: distancia de dHash ≤ 12 entre ambas miniaturas y misma proporción de
   aspecto (2 %, o la inversa).

Si un JPG cumple con dos RAW distintos, no se empareja con ninguno. Ante la duda, el JPG se
importa como foto independiente.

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
