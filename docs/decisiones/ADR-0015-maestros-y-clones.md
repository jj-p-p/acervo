# ADR-0015: maestros y clones

Estado: aceptada. Fecha: 2026-10-27. Reemplaza en parte a ADR-0007 y ADR-0014.

## Contexto

El usuario precisó el objetivo: el original de cada foto no se borra, **se mueve** a la
biblioteca; lo que hay que encontrar y eliminar son sus **clones**: copias idénticas, el JPG
gemelo de un RAW, exportaciones (por ejemplo desde Lightroom) y versiones reescaladas o
recomprimidas (WhatsApp, redes sociales).

## Decisión

### Familia de una foto

Cada foto forma una familia: un **maestro**, que entra a la biblioteca, y cero o más
**clones**. Clases de clon, de más a menos segura:

| Clase | Regla | Propuesta por defecto |
|---|---|---|
| `duplicate` | idéntico byte a byte (ADR-0004) | clon, marcado |
| `raw_twin` | JPG/HEIC gemelo del RAW (6 condiciones de ADR-0005) | clon, marcado |
| `export` | misma fecha EXIF de captura (y subsegundo si ambos lo tienen), misma cámara, dHash ≤ 12 y además es **derivado** | clon, marcado |
| `resized` | sin fecha de captura en común (WhatsApp borra el EXIF), dHash ≤ 6, proporción dentro del 2 % y con **menos píxeles** que el maestro | clon, marcado |

**Derivado** significa que no es un original de cámara del mismo nivel que el maestro: tiene
menos píxeles, o su `Software` difiere del de la cámara del maestro, o le falta la cámara que
el maestro sí declara, o su formato es distinto. **Dos originales de cámara de la misma
resolución nunca son clones entre sí** salvo que sean idénticos byte a byte: así las
ráfagas (fotos casi iguales del mismo segundo) jamás se proponen como clones. Las parecidas
que no cumplen ninguna regla siguen en revisión manual como antes (ADR-0004).

**Elección del maestro** dentro de la familia: RAW; si no hay, la imagen con datos de cámara y
más píxeles; a igualdad, el archivo más grande; a igualdad, la ruta más corta.

### Importación

- El modo por defecto pasa a ser **mover**: el maestro se traslada a la biblioteca. En el
  mismo disco es un renombre. Entre discos es copia, relectura y comparación byte a byte
  contra el origen y, solo si coincide, eliminación del archivo de origen. Eso es mover, no
  perder: el contenido queda verificado en la biblioteca antes de quitarlo de su lugar
  anterior. Cada paso queda en el diario y se puede deshacer (al deshacer vuelve a su disco
  con la misma verificación).
- El modo copiar sigue disponible para quien quiera probar sin tocar nada.
- Los clones **no entran** a la biblioteca y **no se tocan** durante la importación.

### Revisión y eliminación de clones

1. Tras analizar, la pantalla de revisión muestra cada familia lado a lado: maestro y clones
   con su clase, resolución, tamaño, fecha y ruta. El usuario puede desmarcar cualquier clon
   (entonces se importa como foto propia) o cambiar el maestro.
2. Después de importar, **Eliminar clones** (la antigua "Liberar espacio") trabaja en dos
   pasos: preparar (renombre en su mismo disco a `Acervo - clones por eliminar\<lote>\<clase>`,
   deshacible) y eliminar definitivamente con confirmación escrita de la cantidad. Antes de
   eliminar cada clon se comprueba otra vez que su maestro sigue en la biblioteca con su hash,
   y para `duplicate` además la igualdad byte a byte.
3. Los originales que quedaron en su lugar por haber importado en modo copiar se pueden
   liberar con la misma función (clase `in_library`, comparación byte a byte).

## Consecuencias

- Cambia el contrato: `ExclusionReason` gana `Export` y `Resized`; `PlanDecisions` gana los
  clones que el usuario desmarcó y los maestros elegidos a mano.
- ADR-0007: mover entre discos vuelve a ser copia verificada + eliminación del origen.
- ADR-0014: la eliminación se aplica a clones y, en modo copiar, a originales ya copiados.

## Correcciones tras la revisión independiente (2026-10-27)

- **Ráfagas y JPG de cámara.** Un JPG que declara la misma cámara que el maestro y un
  `Software` de cámara nunca es "derivado": solo puede ser gemelo de un RAW (las 6
  condiciones de ADR-0005, incluida la misma raíz) o una foto independiente, aunque tenga
  otro formato o menos píxeles. Así una toma de una ráfaga cuyo RAW no está nunca queda como
  exportación del RAW de otra toma, y un JPG de cámara renombrado se importa.
- **Reescaladas.** Si el maestro tiene fecha de captura EXIF, la distancia de dHash debe ser
  ≤ 3 (antes 6); si no la tiene, sigue ≤ 6. La revisión lado a lado sigue siendo obligatoria
  antes de eliminar.
- **Compañeros.** El compañero (`.xmp`, `.aae`, XML, `.thm`, `.srt`, video de Live Photo) de
  un archivo que queda fuera no hereda su clase de clon: queda en su lugar con la razón
  `companion_of_excluded` y nunca es candidato de "Eliminar clones". Tampoco lo son, en
  ninguna clase, los compañeros copiados en modo copiar.
- **Live Photo.** Un video solo es Live Photo de una imagen si ambos tienen fecha y difieren
  ≤ 3 s; sin fecha es un video independiente.
- **RAW descartados.** Con una política que conserva el JPG ("Solo el JPG"), el RAW que queda
  fuera tiene su propia razón y clase (`raw_discarded`), desmarcada por defecto y con revisión
  obligatoria; ya no se presenta como "JPG gemelo". Los JPG gemelos (`raw_twins`) también
  pasan a estar desmarcados por defecto y a exigir revisión lado a lado.
- **Biblioteca existente (importación disco por disco).** Los ítems de la biblioteca son
  miembros anclados de su familia: el índice (`LibraryIndex`) lleva por ítem su nombre de
  origen, captura EXIF con subsegundo, cámara, software, dimensiones, dHash, formato y familia
  (esquema v2 de la base). En una importación posterior, el gemelo JPG, la exportación o la
  reescalada de un maestro que ya está en la biblioteca se reconocen como clones de ese
  maestro. Si la política conserva la versión nueva, se suma a la familia existente con la
  primera etiqueta libre (`(export 3)` si ya hay `(export)` y `(export 2)`), y las versiones que
  la familia ya tiene ocupan cupo de `max_extras`. Solo los maestros de la biblioteca anclan
  familias, y lo que ya está en la biblioteca nunca pasa a ser clon automáticamente: solo lo
  nuevo puede serlo.

